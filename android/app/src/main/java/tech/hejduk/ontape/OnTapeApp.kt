package tech.hejduk.ontape

import android.app.Application
import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.net.toUri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import ontape.core.FileOpener
import ontape.core.OnTape
import ontape.core.setFileOpener

class OnTapeApp : Application() {
    val onTape: OnTape by lazy { OnTape.open(filesDir.resolve("ontape.db").path) }

    val deck: Deck by lazy { Deck(onTape).also { it.addListener(::onDeckChange) } }

    val startupFailure: Throwable? by lazy { runCatching { deck }.exceptionOrNull() }

    private val scope = MainScope()
    private var ticker: Job? = null

    /** Whether the app's screen is showing; the deck ticks while it is. */
    var uiVisible = false
        set(value) {
            field = value
            if (value && startupFailure == null) keepTicking()
        }

    /**
     * Tapes thrown away but still undoable: hidden from the shelf now and
     * deleted once the snackbar goes. Kept here rather than in the screen, so
     * a deletion still happens if the activity goes away first.
     */
    var binned: Set<Long> by mutableStateOf(emptySet())
        private set

    /** Counts finished deletions, so the shelf knows to reload. */
    var deletions: Int by mutableIntStateOf(0)
        private set

    private val pendingDeletes = mutableMapOf<Long, Job>()

    /** Hides tape [id] and deletes it after a while, unless [undoThrowAway] comes first. */
    fun throwAway(id: Long) {
        if (id in pendingDeletes) return
        binned = binned + id
        // A fallback: normally the snackbar's outcome decides sooner.
        pendingDeletes[id] = scope.launch {
            delay(UNDO_MS)
            delete(id)
        }
    }

    fun undoThrowAway(id: Long) {
        pendingDeletes.remove(id)?.cancel() ?: return
        binned = binned - id
    }

    fun deleteNow(id: Long) {
        pendingDeletes.remove(id)?.cancel() ?: return
        scope.launch { delete(id) }
    }

    private suspend fun delete(id: Long) {
        pendingDeletes -= id
        withContext(Dispatchers.IO) { runCatching { onTape.deleteTape(id) } }
        binned = binned - id
        deletions++
    }

    override fun onCreate() {
        super.onCreate()
        // Without it the speaker can't open and every song plays silently.
        runCatching { NativeAudio.attach(applicationContext) }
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
        const val UNDO_MS = 10_000L
    }
}

val Context.app: OnTapeApp get() = applicationContext as OnTapeApp
