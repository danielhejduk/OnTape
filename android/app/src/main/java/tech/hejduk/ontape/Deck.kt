package tech.hejduk.ontape

import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import ontape.core.DeckEvent
import ontape.core.DeckState
import ontape.core.DeckStatus
import ontape.core.OnTape
import ontape.core.OnTapeException
import ontape.core.describeEvent

/**
 * The deck as the UI and the playback service see it. Sound comes from the
 * core's own speaker thread, which follows the deck by itself; this only
 * presses buttons and keeps [status] fresh.
 */
class Deck(private val onTape: OnTape) {
    var status: DeckStatus by mutableStateOf(onTape.status())
    var title: String? by mutableStateOf(null)
    var song: String? by mutableStateOf(null)
    var message: String? by mutableStateOf(null)

    private var titledTape: Long? = null
    private val listeners = mutableListOf<() -> Unit>()

    /** Whether the tape is turning (playing, winding or cueing). */
    val moving: Boolean
        get() = when (status.state) {
            DeckState.Empty, DeckState.Stopped -> false
            DeckState.Playing, is DeckState.Winding, is DeckState.Cueing -> true
        }

    fun addListener(listener: () -> Unit) {
        listeners += listener
    }

    fun removeListener(listener: () -> Unit) {
        listeners -= listener
    }

    /** Stops the speaker thread; it starts again with the tape. */
    fun releaseSpeaker() = onTape.setAudioEnabled(false)

    init {
        refresh()
    }

    fun load(id: Long) = press {
        if (status.tape != null) it.eject()
        it.insert(id)
        it.play()
    }

    fun play() = press { it.play() }
    fun stop() = press { it.stop() }
    fun fastForward() = press { it.fastForward() }
    fun rewind() = press { it.rewind() }
    fun flip() = press { it.flip() }
    fun eject() = press { it.eject() }

    fun tick() {
        runCatching { onTape.tick() }
            .onSuccess { events -> events.lastOrNull()?.let { message = describe(it) } }
            .onFailure { message = describe(it) }
        refresh()
    }

    private fun press(button: (OnTape) -> Unit) {
        message = runCatching { button(onTape) }.exceptionOrNull()?.let(::describe)
        refresh()
    }

    private fun refresh() {
        status = onTape.status()
        val tape = status.tape
        if (tape?.id != titledTape) {
            titledTape = tape?.id
            title = tape?.let { runCatching { onTape.tapeTitle(it.id) }.getOrNull() }
        }
        song = onTape.songTitle()
        if (moving) onTape.setAudioEnabled(true)
        onTape.takeAudioError()?.let { message = it }
        listeners.toList().forEach { it() }
    }
}

fun describe(event: DeckEvent): String = describeEvent(event)

fun describe(e: Throwable): String = when (e) {
    is OnTapeException.DeckEmpty -> "No tape in the deck"
    is OnTapeException.TapeInDeck -> "Eject the tape first"
    is OnTapeException.NoAudioFile -> "This song's file is missing. Was it moved or deleted?"
    is OnTapeException.Storage -> e.reason
    is OnTapeException.Import -> e.reason
    else -> e.message?.takeIf { it.isNotBlank() } ?: e.toString()
}
