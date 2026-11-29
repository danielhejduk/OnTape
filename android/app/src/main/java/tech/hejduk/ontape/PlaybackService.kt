package tech.hejduk.ontape

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import ontape.core.DeckState
import ontape.core.Direction
import ontape.core.Side

class PlaybackService : Service() {
    private val deck get() = app.deck
    private val handler = Handler(Looper.getMainLooper())
    private val onDeckChange: () -> Unit = { update() }

    /** Keeps the tape turning while the app is in the background. */
    private val ticker = object : Runnable {
        override fun run() {
            if (deck.moving) deck.tick()
            handler.postDelayed(this, TICK_MS)
        }
    }

    private lateinit var session: MediaSession
    private lateinit var notifications: NotificationManager
    private lateinit var audio: AudioManager
    private lateinit var focus: AudioFocusRequest
    private lateinit var wakeLock: PowerManager.WakeLock

    private var shown: NowPlaying? = null
    private var stateShownAt = 0L
    private var foreground = false
    private var hasFocus = false
    private var resumeOnFocusGain = false

    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY && deck.status.state == DeckState.Playing) {
                deck.stop()
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        running = true
        notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(
            NotificationChannel(CHANNEL, getString(R.string.playback_channel), NotificationManager.IMPORTANCE_LOW)
                .apply { setShowBadge(false) }
        )
        audio = getSystemService(AudioManager::class.java)
        focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build()
            )
            .setOnAudioFocusChangeListener(::onFocusChange, handler)
            .build()
        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "OnTape:playback")
            .apply { setReferenceCounted(false) }
        session = MediaSession(this, "OnTape").apply {
            setCallback(Buttons(), handler)
            setSessionActivity(openApp())
            isActive = true
        }
        ContextCompat.registerReceiver(
            this, noisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY),
            ContextCompat.RECEIVER_NOT_EXPORTED
        )
        deck.addListener(onDeckChange)
        handler.post(ticker)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> goForeground(notification(NowPlaying.of(deck)))
            ACTION_PLAY -> deck.play()
            ACTION_STOP -> deck.stop()
            ACTION_FAST_FORWARD -> deck.fastForward()
            ACTION_REWIND -> deck.rewind()
            ACTION_FLIP -> deck.flip()
            ACTION_DISMISS -> if (!deck.moving) stopSelf()
        }
        shown = null
        update()
        return START_NOT_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (!deck.moving) stopSelf()
    }

    override fun onDestroy() {
        running = false
        deck.removeListener(onDeckChange)
        handler.removeCallbacksAndMessages(null)
        unregisterReceiver(noisy)
        abandonFocus()
        if (wakeLock.isHeld) wakeLock.release()
        session.release()
        stopForeground(STOP_FOREGROUND_REMOVE)
        notifications.cancel(NOTIFICATION_ID)
        if (!deck.moving) deck.releaseSpeaker()
        super.onDestroy()
    }

    private fun update() {
        val now = NowPlaying.of(deck)
        if (now.state == DeckState.Empty) {
            stopSelf()
            return
        }

        val stale = deck.moving && SystemClock.elapsedRealtime() - stateShownAt > RESYNC_MS
        if (now == shown && !stale) return
        val before = shown
        shown = now

        session.setPlaybackState(playbackState())
        stateShownAt = SystemClock.elapsedRealtime()
        if (now == before) return

        if (now.metadataChanged(before)) session.setMetadata(metadata(now))
        followAudioFocus(now.state)
        if (deck.moving) wakeLock.acquire(WAKE_LOCK_TIMEOUT_MS) else if (wakeLock.isHeld) wakeLock.release()

        val notification = notification(now)
        if (deck.moving) {
            goForeground(notification)
        } else {
            if (foreground) stopForeground(STOP_FOREGROUND_DETACH)
            foreground = false
            notifications.notify(NOTIFICATION_ID, notification)
        }
    }

    private fun goForeground(notification: Notification) {
        try {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
            foreground = true
        } catch (e: IllegalStateException) { // ForegroundServiceStartNotAllowedException on API 31+
            Log.w(TAG, "can't run in the foreground", e)
            notifications.notify(NOTIFICATION_ID, notification)
        }
    }

    private fun followAudioFocus(state: DeckState) {
        when {
            state == DeckState.Playing -> {
                resumeOnFocusGain = false
                if (!hasFocus) {
                    hasFocus = audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
                    if (!hasFocus) handler.post { deck.stop() }
                }
            }
            !resumeOnFocusGain -> abandonFocus()
        }
    }

    private fun onFocusChange(change: Int) {
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> if (resumeOnFocusGain) {
                resumeOnFocusGain = false
                deck.play()
            }

            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> if (deck.status.state == DeckState.Playing) {
                deck.stop()
                resumeOnFocusGain = true
            }
            AudioManager.AUDIOFOCUS_LOSS -> {
                hasFocus = false
                resumeOnFocusGain = false
                deck.stop()
            }
        }
    }
    private fun abandonFocus() {
        if (hasFocus) audio.abandonAudioFocusRequest(focus)
        hasFocus = false
        resumeOnFocusGain = false
    }

    private fun playbackState(): PlaybackState {
        val tape = deck.status.tape
        val speed = tape?.speed?.toFloat() ?: 0f
        val (state, rate) = when (val s = deck.status.state) {
            DeckState.Empty -> PlaybackState.STATE_NONE to 0f
            DeckState.Stopped -> PlaybackState.STATE_PAUSED to 0f
            DeckState.Playing -> PlaybackState.STATE_PLAYING to speed
            is DeckState.Winding -> winding(s.direction, speed)
            is DeckState.Cueing -> winding(s.direction, speed)
        }
        return PlaybackState.Builder()
            .setActions(ACTIONS)
            .setState(
                state,
                tape?.positionMs?.toLong() ?: PlaybackState.PLAYBACK_POSITION_UNKNOWN,
                rate,
                SystemClock.elapsedRealtime(),
            )
            .addCustomAction(
                PlaybackState.CustomAction.Builder(ACTION_FLIP, getString(R.string.flip), R.drawable.ic_flip).build()
            )
            .build()
    }

    private fun winding(direction: Direction, speed: Float) = if (direction == Direction.FORWARD) PlaybackState.STATE_FAST_FORWARDING to speed else PlaybackState.STATE_REWINDING to -speed

    private fun metadata(now: NowPlaying): MediaMetadata {
        val tape = now.title ?: getString(R.string.app_name)
        val side = getString(R.string.side, now.side?.name.orEmpty())
        return MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, now.song ?: tape)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, if (now.song != null) "$tape · $side" else side)
            .putString(MediaMetadata.METADATA_KEY_ALBUM, tape)
            .putLong(MediaMetadata.METADATA_KEY_DURATION, now.sideLenMs)
            .build()
    }

    private fun notification(now: NowPlaying): Notification {
        val tape = now.title ?: getString(R.string.app_name)
        val playing = now.state == DeckState.Playing
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(now.song ?: tape)
            .setContentText(getString(R.string.side, now.side?.name.orEmpty()))
            .setSubText(tape.takeIf { now.song != null })
            .setContentIntent(openApp())
            .setDeleteIntent(press(ACTION_DISMISS))
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .addAction(action(R.drawable.ic_rewind, R.string.rewind, ACTION_REWIND))
            .addAction(
                if (playing) action(R.drawable.ic_stop, R.string.stop, ACTION_STOP)
                else action(R.drawable.ic_play, R.string.play, ACTION_PLAY)
            )
            .addAction(action(R.drawable.ic_fast_forward, R.string.fast_forward, ACTION_FAST_FORWARD))
            .addAction(action(R.drawable.ic_flip, R.string.flip, ACTION_FLIP))
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(session.sessionToken)
                    .setShowActionsInCompactView(0, 1, 2)
            )
            .build()
    }

    private fun action(icon: Int, label: Int, action: String) = Notification.Action.Builder(Icon.createWithResource(this, icon), getString(label), press(action)).build()

    private fun press(action: String): PendingIntent = PendingIntent.getService(
        this, action.hashCode(),
        Intent(this, PlaybackService::class.java).setAction(action),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private fun openApp(): PendingIntent = PendingIntent.getActivity(
        this, 0,
        Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private inner class Buttons : MediaSession.Callback() {
        override fun onPlay() = deck.play()
        override fun onPause() = deck.stop()
        override fun onStop() = deck.stop()
        override fun onSkipToNext() = deck.fastForward()
        override fun onSkipToPrevious() = deck.rewind()
        override fun onFastForward() = deck.fastForward()
        override fun onRewind() = deck.rewind()
        override fun onCustomAction(action: String, extras: android.os.Bundle?) {
            if (action == ACTION_FLIP) deck.flip()
        }
    }

    private data class NowPlaying(
        val state: DeckState,
        val tapeId: Long?,
        val side: Side?,
        val sideLenMs: Long,
        val title: String?,
        val song: String?,
    ) {
        fun metadataChanged(before: NowPlaying?) =
            before == null || tapeId != before.tapeId || side != before.side || title != before.title || song != before.song

        companion object {
            fun of(deck: Deck) = NowPlaying(
                state = deck.status.state,
                tapeId = deck.status.tape?.id,
                side = deck.status.tape?.facing,
                sideLenMs = deck.status.tape?.sideLenMs?.toLong() ?: 0L,
                title = deck.title,
                song = deck.song,
            )
        }
    }

    companion object {
        private const val TAG = "PlaybackService"
        private const val CHANNEL = "playback"
        private const val NOTIFICATION_ID = 1
        private const val RESYNC_MS = 1000L
        private const val TICK_MS = 100L
        private const val WAKE_LOCK_TIMEOUT_MS = 2 * 60 * 60 * 1000L

        private const val ACTION_START = "tech.hejduk.ontape.START"
        private const val ACTION_PLAY = "tech.hejduk.ontape.PLAY"
        private const val ACTION_STOP = "tech.hejduk.ontape.STOP"
        private const val ACTION_FAST_FORWARD = "tech.hejduk.ontape.FAST_FORWARD"
        private const val ACTION_REWIND = "tech.hejduk.ontape.REWIND"
        private const val ACTION_FLIP = "tech.hejduk.ontape.FLIP"
        private const val ACTION_DISMISS = "tech.hejduk.ontape.DISMISS"

        private const val ACTIONS = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or
        PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP or
        PlaybackState.ACTION_FAST_FORWARD or PlaybackState.ACTION_REWIND or
        PlaybackState.ACTION_SKIP_TO_NEXT or PlaybackState.ACTION_SKIP_TO_PREVIOUS

        var running = false
            private set

        fun start(context: Context) {
            running = true
            try {
                context.startForegroundService(Intent(context, PlaybackService::class.java).setAction(ACTION_START))
            } catch (e: IllegalStateException) {
                running = false
                Log.w(TAG, "can't start playback service", e)
            }
        }
    }
}