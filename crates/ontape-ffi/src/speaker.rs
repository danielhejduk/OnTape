//! The speaker: a thread that plays whatever song the deck has under the
//! head, through the core's player, so the app only has to press buttons.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ontape_core::player::{self, Player};
use ontape_core::session::DeckSession;

/// How often the speaker catches up with the deck.
const SYNC_EVERY: Duration = Duration::from_millis(50);
/// After this long with nothing to play the audio device is let go, so an
/// idle deck doesn't keep it open (and the phone awake).
const IDLE_CLOSE: Duration = Duration::from_secs(10);
/// How long to wait before trying an audio device that failed to open again.
const RETRY_OPEN: Duration = Duration::from_secs(5);

/// The last thing that went wrong with playback, until the app takes it.
pub(crate) type Trouble = Arc<Mutex<Option<String>>>;

pub(crate) struct Speaker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Speaker {
    pub(crate) fn start(
        session: Arc<Mutex<DeckSession>>,
        error: Trouble,
    ) -> std::io::Result<Speaker> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("ontape-speaker".into())
            .spawn({
                let stop = stop.clone();
                move || run(&session, &error, &stop)
            })?;
        Ok(Speaker {
            stop,
            thread: Some(thread),
        })
    }

    /// False once the thread has ended (it only ends early if it could not recover).
    pub(crate) fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(session: &Mutex<DeckSession>, error: &Mutex<Option<String>>, stop: &AtomicBool) {
    // The audio stream can't move between threads, so the player is made,
    // used and dropped on this one.
    let mut player: Option<Player> = None;
    let mut last_heard = Instant::now();
    let mut next_open = Instant::now();
    let mut reported: Option<String> = None;
    let mut report = |message: Option<String>| {
        if message.is_some() && message != reported {
            *lock(error) = message.clone();
        }
        reported = message;
    };

    while !stop.load(Ordering::Relaxed) {
        let step = catch_unwind(AssertUnwindSafe(|| {
            let status = lock(session).deck().status();
            if player::audible(&status).is_some() {
                last_heard = Instant::now();
                if player.is_none() && Instant::now() >= next_open {
                    // Opened without the session locked: it can take a while.
                    match Player::open(1.0) {
                        Ok(opened) => player = Some(opened),
                        Err(e) => {
                            next_open = Instant::now() + RETRY_OPEN;
                            report(Some(format!("{e}. Playing silently.")));
                        }
                    }
                }
            } else if player.is_some() && last_heard.elapsed() >= IDLE_CLOSE {
                player = None;
            }

            if let Some(player) = &mut player {
                // The session is locked only to look up a new song's file, not
                // while the audio is (re)loaded. The player reports a bad track once.
                match player.sync(&status, |track| lock(session).store().track_path(track)) {
                    Ok(()) => report(None),
                    Err(e) => report(Some(format!("Playback: {e}"))),
                }
            }
        }));
        if step.is_err() {
            // Start over with a fresh player rather than lose sound for good.
            player = None;
            next_open = Instant::now() + RETRY_OPEN;
            report(Some("Playback stopped unexpectedly. Trying again.".into()));
        }
        thread::sleep(SYNC_EVERY);
    }
}
