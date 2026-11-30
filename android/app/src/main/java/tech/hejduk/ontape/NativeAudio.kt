package tech.hejduk.ontape

import android.content.Context

/**
 * Lets the Rust core's audio backend (cpal on AAudio) reach the Java VM and
 * the app's context, which it needs to open the speaker. UniFFI loads the
 * library through JNA; loading it here too only registers this JNI method.
 */
object NativeAudio {
    init {
        System.loadLibrary("ontape_ffi")
    }

    /** Call once at start-up, before anything is played. */
    @JvmStatic
    external fun attach(context: Context)
}
