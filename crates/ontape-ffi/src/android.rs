//! Hands the Java VM and the app's `Context` to `ndk-context`, which cpal's
//! AAudio backend asks for as soon as it opens a stream. Without it opening
//! the speaker panics ("android context was not initialized") and there is
//! no sound. UniFFI loads this library through JNA, so this one call is plain
//! JNI, made from `NativeAudio.attach` in the app.

use std::ffi::c_void;
use std::ptr;
use std::sync::Once;

use jni_sys::{JNIEnv, JavaVM, jclass, jobject};

static ATTACHED: Once = Once::new();

/// `tech.hejduk.ontape.NativeAudio.attach(context: Context)`. Only the first
/// call counts; `context` should be the application context, which lives as
/// long as the process.
#[unsafe(no_mangle)]
pub extern "system" fn Java_tech_hejduk_ontape_NativeAudio_attach(
    env: *mut JNIEnv,
    _class: jclass,
    context: jobject,
) {
    ATTACHED.call_once(|| {
        // SAFETY: `env` is the JNIEnv of the calling thread, valid for this
        // call, and `context` a live local reference handed in by the VM.
        unsafe {
            let functions = &**env;
            let mut vm: *mut JavaVM = ptr::null_mut();
            if (functions.v1_1.GetJavaVM)(env, &mut vm) != 0 || vm.is_null() {
                return;
            }
            // A global reference, so the context outlives this call; never freed.
            let context = (functions.v1_1.NewGlobalRef)(env, context);
            if context.is_null() {
                return;
            }
            ndk_context::initialize_android_context(vm.cast::<c_void>(), context.cast::<c_void>());
        }
    });
}
