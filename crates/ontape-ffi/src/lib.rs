#[cfg(target_os = "android")]
mod android;
mod error;
mod ontape;
mod speaker;
mod types;

pub use error::OnTapeError;
pub use ontape::OnTape;
pub use types::*;

uniffi::setup_scaffolding!();

#[uniffi::export]
pub fn version() -> String {
    ontape_core::version().to_owned()
}

/// Opens `content://` URIs for the core, which can only read files. Android's
/// storage picker hands out such URIs instead of paths.
#[uniffi::export(callback_interface)]
pub trait FileOpener: Send + Sync {
    /// Opens `uri` for reading and hands over its file descriptor, which the
    /// core then owns and closes; `None` if it can't be opened.
    fn open_fd(&self, uri: String) -> Option<i32>;
}

/// Sets how tracks recorded from `content://` URIs are opened, for the whole
/// process. Call it once at start-up, before playing or importing.
#[uniffi::export]
pub fn set_file_opener(opener: Box<dyn FileOpener>) {
    ontape_core::audio::set_file_opener(move |uri| {
        let fd = opener.open_fd(uri.to_owned()).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, format!("can't open {uri}"))
        })?;
        Ok(file_from_fd(fd))
    });
}

#[cfg(unix)]
fn file_from_fd(fd: i32) -> std::fs::File {
    use std::os::fd::FromRawFd;
    // SAFETY: the opener hands over a freshly opened descriptor that nothing
    // else owns (Android's `ParcelFileDescriptor.detachFd()`).
    unsafe { std::fs::File::from_raw_fd(fd) }
}
