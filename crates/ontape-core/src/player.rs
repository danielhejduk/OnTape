//! Audio output that follows a deck: whatever track is under the head while
//! the deck plays comes out of the speakers, at the same offset.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rodio::{DeviceSinkBuilder, MixerDeviceSink};

use crate::audio::{AudioError, FileSource, ReadFailure};
use crate::deck::{DeckState, DeckStatus};
use crate::store::StoreError;
use crate::tape::{Source, TrackId};

/// How far the audio may drift from the tape before it is re-seeked.
pub const MAX_DRIFT: Duration = Duration::from_millis(400);

#[derive(Debug)]
pub enum PlaybackError {
    Device(rodio::DeviceSinkError),
    NoFile(TrackId),
    Audio(AudioError),
    Store(StoreError),
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaybackError::Device(e) => write!(f, "no audio output: {e}"),
            PlaybackError::NoFile(id) => write!(f, "track {} has no audio file", id.0),
            PlaybackError::Audio(e) => e.fmt(f),
            PlaybackError::Store(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PlaybackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlaybackError::Device(e) => Some(e),
            PlaybackError::NoFile(_) => None,
            PlaybackError::Audio(e) => Some(e),
            PlaybackError::Store(e) => Some(e),
        }
    }
}

impl From<StoreError> for PlaybackError {
    fn from(e: StoreError) -> Self {
        PlaybackError::Store(e)
    }
}

impl From<AudioError> for PlaybackError {
    fn from(e: AudioError) -> Self {
        PlaybackError::Audio(e)
    }
}

/// Length of an audio file, read from its headers.
pub fn probe_len(path: &Path) -> Result<Duration, AudioError> {
    FileSource::open(path)?.len()
}

/// The track and offset that should be audible for this deck status, if any.
pub fn audible(status: &DeckStatus) -> Option<(TrackId, Duration)> {
    if status.state != DeckState::Playing {
        return None;
    }
    match status.tape.as_ref()?.source? {
        Source::Track { track, offset } => Some((track, offset)),
        Source::Silence => None,
    }
}

/// What `sync` does to bring the audio in line with the tape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Keep,
    Seek,
    Load,
}

/// Decides what to do about `track` playing at `offset`, given what is loaded
/// (and whether it can seek), whether it has run out, and where it is.
fn next_step(
    loaded: Option<(TrackId, bool)>,
    finished: bool,
    pos: Duration,
    track: TrackId,
    offset: Duration,
    rate: f64,
) -> Step {
    match loaded {
        Some((current, seekable)) if current == track => {
            // Finished early (file shorter than its slot on tape): stay quiet.
            // A song that cannot seek plays on from wherever it is.
            let in_step = pos.abs_diff(offset) <= MAX_DRIFT.mul_f64(rate.max(1.0));
            if finished || in_step || !seekable {
                Step::Keep
            } else {
                Step::Seek
            }
        }
        _ => Step::Load,
    }
}

/// The song in the player. Also set after a failed load, so it is not retried every tick.
struct Loaded {
    track: TrackId,
    /// Cleared once a seek fails, so the song is never re-seeked (or reloaded) again.
    seekable: bool,
    failure: ReadFailure,
}

pub struct Player {
    // Dropping the sink closes the audio device, so it lives as long as the player.
    _sink: MixerDeviceSink,
    player: rodio::Player,
    rate: f64,
    loaded: Option<Loaded>,
}

impl Player {
    /// Opens the default audio device. `rate` is how fast the deck's clock runs
    /// relative to real time; the audio is sped up to match.
    pub fn open(rate: f64) -> Result<Player, PlaybackError> {
        let mut sink = DeviceSinkBuilder::open_default_sink().map_err(PlaybackError::Device)?;
        sink.log_on_drop(false);
        let player = rodio::Player::connect_new(sink.mixer());
        player.set_speed(rate as f32);
        Ok(Player {
            _sink: sink,
            player,
            rate,
            loaded: None,
        })
    }

    /// Brings the audio in line with the deck. Call it often (every ~100 ms).
    /// `path_of` looks up a track's audio file; it is only called to load a new song.
    pub fn sync(
        &mut self,
        status: &DeckStatus,
        path_of: impl FnOnce(TrackId) -> Result<Option<PathBuf>, StoreError>,
    ) -> Result<(), PlaybackError> {
        let Some((track, offset)) = audible(status) else {
            if self.loaded.take().is_some() {
                self.player.clear();
            }
            return Ok(());
        };

        if let Some(loaded) = &self.loaded
            && loaded.track == track
            && let Some(error) = loaded.failure.take()
        {
            return Err(error.into());
        }
        let step = next_step(
            self.loaded.as_ref().map(|l| (l.track, l.seekable)),
            self.player.empty(),
            self.player.get_pos(),
            track,
            offset,
            self.rate,
        );
        match step {
            Step::Keep => Ok(()),
            Step::Seek => {
                if self.player.try_seek(offset).is_err()
                    && let Some(loaded) = &mut self.loaded
                {
                    loaded.seekable = false;
                }
                Ok(())
            }
            Step::Load => {
                self.player.clear();
                self.loaded = Some(Loaded {
                    track,
                    seekable: true,
                    failure: ReadFailure::default(),
                });
                let path = path_of(track)?.ok_or(PlaybackError::NoFile(track))?;
                let source = FileSource::open(&path)?;
                let failure = source.failure();
                self.player.append(source);
                let seekable = offset.is_zero() || self.player.try_seek(offset).is_ok();
                self.loaded = Some(Loaded {
                    track,
                    seekable,
                    failure,
                });
                self.player.play();
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::clock::ManualClock;
    use crate::deck::Deck;
    use crate::tape::{LayoutOptions, TapeId, TrackInfo, layout_album};

    fn deck() -> (Arc<ManualClock>, Deck) {
        let clock = Arc::new(ManualClock::new());
        let tracks = [TrackInfo {
            id: TrackId(1),
            len: Duration::from_secs(60),
        }];
        let tape = layout_album(&tracks, &LayoutOptions::default())
            .unwrap()
            .remove(0);
        let mut deck = Deck::new(clock.clone());
        deck.insert(TapeId(1), tape).unwrap();
        (clock, deck)
    }

    #[test]
    fn silent_unless_playing_a_track() {
        let (clock, mut deck) = deck();
        assert_eq!(audible(&deck.status()), None);

        deck.play().unwrap();
        // Past whatever leader the layout put before the first song.
        clock.advance(Duration::from_secs(20));
        let (track, offset) = audible(&deck.status()).expect("a song is under the head");
        assert_eq!(track, TrackId(1));
        assert!(!offset.is_zero() && offset <= Duration::from_secs(20));

        deck.stop().unwrap();
        assert_eq!(audible(&deck.status()), None);
    }

    const SONG: TrackId = TrackId(1);

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn loads_when_nothing_or_another_song_is_loaded() {
        assert_eq!(
            next_step(None, true, secs(0), SONG, secs(5), 1.0),
            Step::Load
        );
        let other = Some((TrackId(2), true));
        assert_eq!(
            next_step(other, false, secs(5), SONG, secs(5), 1.0),
            Step::Load
        );
    }

    #[test]
    fn keep_a_song_that_is_in_step_and_seeks_one_that_drifted() {
        let loaded = Some((SONG, true));
        let near = secs(5) + MAX_DRIFT;
        assert_eq!(
            next_step(loaded, false, near, SONG, secs(5), 1.0),
            Step::Keep
        );
        assert_eq!(
            next_step(loaded, false, secs(9), SONG, secs(5), 1.0),
            Step::Seek
        );
        assert_eq!(
            next_step(loaded, false, secs(1), SONG, secs(5), 1.0),
            Step::Seek
        );
        // A deck running fast is allowed proportionally more drift.
        assert_eq!(
            next_step(loaded, false, secs(6), SONG, secs(5), 4.0),
            Step::Keep
        );
    }

    #[test]
    fn a_song_that_cannot_seek_is_never_reloaded() {
        let stuck = Some((SONG, false));
        for tick in 0..50 {
            let pos = Duration::from_millis(100 * tick);
            let offset = secs(30) + pos;
            assert_eq!(next_step(stuck, false, pos, SONG, offset, 1.0), Step::Keep);
        }
    }

    #[test]
    fn a_finished_song_stays_quiet() {
        let loaded = Some((SONG, true));
        assert_eq!(
            next_step(loaded, true, secs(0), SONG, secs(50), 1.0),
            Step::Keep
        );
    }
}
