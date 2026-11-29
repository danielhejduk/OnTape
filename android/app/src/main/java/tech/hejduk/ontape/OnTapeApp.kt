package tech.hejduk.ontape

import android.app.Application
import android.content.Context
import androidx.core.net.toUri
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import ontape.core.FileOpener
import ontape.core.OnTape
import ontape.core.setFileOpener

class OnTapeApp : Application() {
    val onTape: OnTape by lazy { OnTape.open(filesDir.resolve("ontape.db").path) }

    val deck: Deck by lazy { Deck(onTape).also { it.addListener(::onDeckChange) } }

    private val scope = MainScope()
    private var ticker: Job? = null

    /** Whether the app's screen is showing; the deck ticks while it is. */
    var uiVisible = false
        set(value) {
            field = value
            if (value) keepTicking()
        }

    override fun onCreate() {
        super.onCreate()
        // Tracks picked through the storage picker are content:// URIs, which
        // only the content resolver can open.
        setFileOpener(object : FileOpener {
            override fun openFd(uri: String): Int? =
                runCatching { contentResolver.openFileDescriptor(uri.toUri(), "r")?.detachFd() }.getOrNull()
        })
    }

    private fun onDeckChange() {
        if (deck.moving) {
            keepTicking()
            if (!PlaybackService.running) PlaybackService.start(this)
        }
    }

    /**
     * The one clock that moves the deck on, while the tape turns or the
     * screen shows it. The playback service keeps the process (and the CPU)
     * awake meanwhile.
     */
    private fun keepTicking() {
        if (ticker?.isActive == true) return
        ticker = scope.launch {
            while (deck.moving || uiVisible) {
                deck.tick()
                delay(TICK_MS)
            }
        }
    }

    private companion object {
        const val TICK_MS = 100L
    }
}

val Context.app: OnTapeApp get() = applicationContext as OnTapeApp
