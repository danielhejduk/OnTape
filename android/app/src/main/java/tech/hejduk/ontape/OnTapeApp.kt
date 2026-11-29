package tech.hejduk.ontape

import android.app.Application
import android.content.Context
import ontape.core.OnTape

class OnTapeApp : Application() {
    val onTape: OnTape by lazy { OnTape.open(filesDir.resolve("ontape.db").path) }

    val deck: Deck by lazy { Deck(onTape).also { it.addListener(::keepPlaying) } }

    private fun keepPlaying() {
        if (deck.moving && !PlaybackService.running) PlaybackService.start(this)
    }
}

val Context.app: OnTapeApp get() = applicationContext as OnTapeApp