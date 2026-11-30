use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use ontape_core::clock::{Clock, SystemClock};
use ontape_core::library;
use ontape_core::player;
use ontape_core::session::DeckSession;
use ontape_core::store::Store;
use ontape_core::tape::{Direction, Source, TapeId, TrackId};
use ontape_core::{tape_map, transport};

use crate::error::OnTapeError;
use crate::speaker::{self, Speaker, Trouble};
use crate::types::{DeckEvent, DeckStatus, ImportTrack, RecordedTape, TapeMap, TapeSummary};

type Result<T, E = OnTapeError> = std::result::Result<T, E>;

/// One tape deck and the shelf of tapes it plays from.
///
/// Every method is safe to call from any thread. Importing is slow; call it
/// off the main thread.
#[derive(uniffi::Object)]
pub struct OnTape {
    session: Arc<Mutex<DeckSession>>,
    speaker: Mutex<Option<Speaker>>,
    /// Messages for the user (playback trouble, failed saves), until the app takes them.
    trouble: Trouble,
    /// The title of the last song asked about, so `song_title` need not query
    /// the database on every frame.
    song: Mutex<Option<(TrackId, Option<String>)>>,
}

impl OnTape {
    fn with_clock(store: Store, clock: Arc<dyn Clock>) -> Result<OnTape> {
        Ok(OnTape {
            session: Arc::new(Mutex::new(DeckSession::open(store, 0, clock)?)),
            speaker: Mutex::new(None),
            trouble: Trouble::default(),
            song: Mutex::new(None),
        })
    }

    /// Forgets the cached song title (after the tracks in the library change).
    fn forget_song(&self) {
        *speaker::lock(&self.song) = None;
    }

    fn tell(&self, message: String) {
        *speaker::lock(&self.trouble) = Some(message);
    }

    fn lock(&self) -> MutexGuard<'_, DeckSession> {
        speaker::lock(&self.session)
    }

    fn button(
        &self,
        press: impl FnOnce(&mut DeckSession) -> Result<(), ontape_core::session::SessionError>,
    ) -> Result<()> {
        Ok(press(&mut self.lock())?)
    }
}

#[uniffi::export]
impl OnTape {
    /// Opens (or creates) the library database at `db_path`, with the deck as
    /// it was left.
    #[uniffi::constructor]
    pub fn open(db_path: String) -> Result<Arc<OnTape>> {
        let store = Store::open_creating_dir(&db_path)?;
        let notice = store.set_aside_notice();
        let ontape = OnTape::with_clock(store, Arc::new(SystemClock))?;
        if let Some(notice) = notice {
            ontape.tell(notice);
        }
        Ok(Arc::new(ontape))
    }

    // Shelf

    pub fn list_tapes(&self) -> Result<Vec<TapeSummary>> {
        let session = self.lock();
        let tapes = session.store().list_tapes()?;
        Ok(tapes.into_iter().map(Into::into).collect())
    }

    pub fn tape_title(&self, id: i64) -> Result<String> {
        Ok(self.lock().store().tape_title(TapeId(id))?)
    }

    /// Throws a tape away. The tape in the deck has to be ejected first.
    pub fn delete_tape(&self, id: i64) -> Result<()> {
        self.button(|s| s.delete_tape(TapeId(id)))?;
        self.forget_song();
        Ok(())
    }

    /// Records an audio file, or a folder of them, onto one or more album
    /// tapes. `title` defaults to the folder (or file) name. Slow: reads every
    /// file first.
    pub fn import_album(&self, path: String, title: Option<String>) -> Result<Vec<RecordedTape>> {
        // Scanning reads every file, so the deck stays usable meanwhile.
        let album = library::scan(Path::new(&path), title)?;
        let recorded = library::record(self.lock().store_mut(), &album)?;
        self.forget_song();
        Ok(recorded.into_iter().map(Into::into).collect())
    }

    /// Records these audio files, in this order, onto one or more album tapes
    /// titled `title`. A track without a title is named after its file. Slow:
    /// reads every file first, and records nothing if any of them is bad.
    pub fn import_tracks(
        &self,
        title: String,
        tracks: Vec<ImportTrack>,
    ) -> Result<Vec<RecordedTape>> {
        let mut files = Vec::with_capacity(tracks.len());
        for track in tracks {
            let path = PathBuf::from(track.path);
            let len = player::probe_len(&path).map_err(library::LibraryError::from)?;
            let title = track.title.unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            files.push(library::ScannedFile { path, title, len });
        }
        let album = library::ScannedAlbum { title, files };
        let recorded = library::record(self.lock().store_mut(), &album)?;
        self.forget_song();
        Ok(recorded.into_iter().map(Into::into).collect())
    }

    // Buttons

    pub fn insert(&self, id: i64) -> Result<()> {
        self.button(|s| s.insert(TapeId(id)))
    }

    /// Puts tape `id` in the deck, ejecting the one there first (its place is
    /// kept). The deck is left as it was if tape `id` cannot be loaded.
    pub fn change_tape(&self, id: i64) -> Result<()> {
        self.button(|s| s.change_tape(TapeId(id)))
    }

    /// Takes the tape out and returns its id.
    pub fn eject(&self) -> Result<i64> {
        Ok(self.lock().eject()?.0)
    }

    pub fn play(&self) -> Result<()> {
        self.button(DeckSession::play)
    }

    pub fn stop(&self) -> Result<()> {
        self.button(DeckSession::stop)
    }

    /// Pressing it again while winding forward stops the tape.
    pub fn fast_forward(&self) -> Result<()> {
        self.button(|s| s.wind(Direction::Forward))
    }

    /// Pressing it again while rewinding stops the tape.
    pub fn rewind(&self) -> Result<()> {
        self.button(|s| s.wind(Direction::Backward))
    }

    /// Winds forward fast while playing; `release_cue` goes back to play.
    pub fn cue(&self) -> Result<()> {
        self.button(|s| s.cue(Direction::Forward))
    }

    /// Winds backward fast while playing; `release_cue` goes back to play.
    pub fn review(&self) -> Result<()> {
        self.button(|s| s.cue(Direction::Backward))
    }

    pub fn release_cue(&self) -> Result<()> {
        self.button(DeckSession::release_cue)
    }

    pub fn flip(&self) -> Result<()> {
        self.button(DeckSession::flip)
    }

    pub fn reset_counter(&self) -> Result<()> {
        self.button(DeckSession::reset_counter)
    }

    // Time

    /// Moves the deck on to now and saves it now and then. Call it about every
    /// 100 ms while the deck is moving. Returns what the deck did by itself.
    /// A failing save is reported through `take_trouble`, once per run of failures.
    pub fn tick(&self) -> Vec<DeckEvent> {
        let (events, failed) = {
            let mut session = self.lock();
            (session.tick(), session.take_save_error())
        };
        if let Some(e) = failed {
            self.tell(format!("Saving failed: {e}"));
        }
        events.into_iter().map(Into::into).collect()
    }

    pub fn status(&self) -> DeckStatus {
        self.lock().deck().status().into()
    }

    // Sound

    /// Turns the speaker on or off. While it is on, a thread plays whatever
    /// song is under the head as the deck plays; it lets go of the audio
    /// device by itself when there has been nothing to play for a while.
    pub fn set_audio_enabled(&self, enabled: bool) {
        let mut speaker = speaker::lock(&self.speaker);
        // A speaker whose thread has ended is started again.
        if !enabled || speaker.as_ref().is_some_and(|s| !s.is_running()) {
            // Dropping it stops the thread and waits for it.
            *speaker = None;
        }
        if enabled && speaker.is_none() {
            match Speaker::start(self.session.clone(), self.trouble.clone()) {
                Ok(started) => *speaker = Some(started),
                Err(e) => self.tell(format!("No sound: {e}")),
            }
        }
    }

    /// What last went wrong (with playback or saving), once; `None` if nothing did.
    pub fn take_trouble(&self) -> Option<String> {
        speaker::lock(&self.trouble).take()
    }

    /// The title of the song under the head; `None` over blank tape or a
    /// song without a title.
    pub fn song_title(&self) -> Option<String> {
        let session = self.lock();
        let Source::Track { track, .. } = session.deck().status().tape?.source? else {
            return None;
        };
        let mut song = speaker::lock(&self.song);
        match &*song {
            Some((cached, title)) if *cached == track => title.clone(),
            _ => {
                let title = session.store().track_title(track).ok().flatten();
                *song = Some((track, title.clone()));
                title
            }
        }
    }

    /// Both sides of the tape in the deck split into songs and silence, for
    /// the tape bar; `None` when the deck is empty.
    pub fn tape_map(&self) -> Option<TapeMap> {
        let session = self.lock();
        let (_, tape) = session.deck().tape()?;
        let map = tape_map::TapeMap::new(tape, |track| {
            session.store().track_title(track).ok().flatten()
        });
        Some((&map).into())
    }

    /// Which song on the side (1, 2, …) is under the head, or 0 before the
    /// first one; `None` when the deck is empty.
    pub fn song_number(&self) -> Option<u32> {
        let session = self.lock();
        let (_, tape) = session.deck().tape()?;
        let status = session.deck().status().tape?;
        let number = transport::song_number(tape, status.facing, status.position);
        Some(number.try_into().unwrap_or(u32::MAX))
    }

    pub fn track_title(&self, track_id: u64) -> Result<Option<String>> {
        Ok(self.lock().store().track_title(TrackId(track_id))?)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ontape_core::clock::ManualClock;

    use super::*;
    use crate::types::{
        DeckState, Direction, Side, Source, Toggle, WindAction, describe_event, play_pause,
        wind_press,
    };

    fn ontape() -> (Arc<ManualClock>, OnTape, i64) {
        let clock = Arc::new(ManualClock::new());
        let mut store = Store::open_in_memory().unwrap();
        let recorded =
            library::record_lengths(&mut store, "Album", &[Duration::from_secs(3 * 60)]).unwrap();
        let ontape = OnTape::with_clock(store, clock.clone()).unwrap();
        (clock, ontape, recorded[0].id.0)
    }

    #[test]
    fn open_creates_the_database() {
        let dir = std::env::temp_dir().join(format!("ontape-ffi-test-{}", std::process::id()));
        let db = dir.join("nested").join("ontape.db");
        let ontape = OnTape::open(db.to_string_lossy().into_owned()).unwrap();
        assert!(ontape.list_tapes().unwrap().is_empty());
        assert_eq!(ontape.status().state, DeckState::Empty);
        drop(ontape);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lists_tapes() {
        let (_, ontape, id) = ontape();
        let tapes = ontape.list_tapes().unwrap();
        assert_eq!(tapes.len(), 1);
        assert_eq!(tapes[0].id, id);
        assert_eq!(tapes[0].title, "Album");
        assert_eq!(tapes[0].facing, Side::A);
        assert_eq!(tapes[0].position_ms, 0);
        assert_eq!(ontape.tape_title(id).unwrap(), "Album");
    }

    #[test]
    fn plays_a_track_after_the_leader() {
        let (clock, ontape, id) = ontape();
        ontape.insert(id).unwrap();
        ontape.play().unwrap();
        clock.advance(Duration::from_secs(20));
        assert!(ontape.tick().is_empty());

        let status = ontape.status();
        assert_eq!(status.state, DeckState::Playing);
        let tape = status.tape.unwrap();
        assert_eq!(tape.id, id);
        assert_eq!(tape.position_ms, 20_000);
        assert!(matches!(
            tape.source,
            Some(Source::Track { offset_ms, .. }) if offset_ms > 0 && offset_ms <= 20_000
        ));
    }

    #[test]
    fn tick_reports_end_of_side() {
        let (clock, ontape, id) = ontape();
        ontape.insert(id).unwrap();
        ontape.play().unwrap();
        let side_len = ontape.status().tape.unwrap().side_len_ms;
        clock.advance(Duration::from_millis(side_len + 1000));
        assert_eq!(ontape.tick(), vec![DeckEvent::EndOfSide { side: Side::A }]);
        assert_eq!(ontape.status().state, DeckState::Stopped);
    }

    #[test]
    fn deck_errors_map_to_variants() {
        let (_, ontape, id) = ontape();
        assert_eq!(ontape.play(), Err(OnTapeError::DeckEmpty));
        assert_eq!(ontape.eject(), Err(OnTapeError::DeckEmpty));
        assert_eq!(ontape.insert(99), Err(OnTapeError::TapeNotFound { id: 99 }));
        ontape.insert(id).unwrap();
        assert_eq!(ontape.insert(id), Err(OnTapeError::DeckOccupied));
        assert_eq!(ontape.cue(), Err(OnTapeError::NotPlaying));
        assert_eq!(ontape.delete_tape(id), Err(OnTapeError::TapeInDeck { id }));
        assert_eq!(ontape.eject(), Ok(id));
        ontape.delete_tape(id).unwrap();
        assert!(ontape.list_tapes().unwrap().is_empty());
    }

    #[test]
    fn speaker_turns_on_and_off() {
        let (_, ontape, _) = ontape();
        // Off when it was never on does nothing.
        ontape.set_audio_enabled(false);
        // With nothing to play it never opens an audio device, so this works
        // without one.
        ontape.set_audio_enabled(true);
        ontape.set_audio_enabled(true);
        assert!(speaker::lock(&ontape.speaker).is_some());
        ontape.set_audio_enabled(false);
        assert!(speaker::lock(&ontape.speaker).is_none());
        assert_eq!(ontape.take_trouble(), None);
    }

    #[test]
    fn trouble_is_taken_once() {
        let (_, ontape, _) = ontape();
        ontape.tell("no audio output".into());
        assert_eq!(ontape.take_trouble().as_deref(), Some("no audio output"));
        assert_eq!(ontape.take_trouble(), None);
    }

    #[test]
    fn change_tape_swaps_the_tape_in_the_deck() {
        let (_, ontape, id) = ontape();
        let other = library::record_lengths(
            ontape.lock().store_mut(),
            "Other",
            &[Duration::from_secs(60)],
        )
        .unwrap()[0]
            .id
            .0;
        ontape.change_tape(id).unwrap();
        ontape.change_tape(other).unwrap();
        assert_eq!(ontape.status().tape.unwrap().id, other);
        assert_eq!(
            ontape.change_tape(99),
            Err(OnTapeError::TapeNotFound { id: 99 })
        );
        assert_eq!(ontape.status().tape.unwrap().id, other);
    }

    #[test]
    fn open_reports_a_library_it_set_aside() {
        let dir = std::env::temp_dir().join(format!("ontape-ffi-aside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("ontape.db");
        std::fs::write(&db, vec![b'x'; 4096]).unwrap();
        let ontape = OnTape::open(db.to_string_lossy().into_owned()).unwrap();
        assert!(ontape.take_trouble().unwrap().contains("set aside"));
        drop(ontape);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_no_song_over_blank_tape() {
        let (_, ontape, id) = ontape();
        assert_eq!(ontape.song_title(), None);
        // The tape starts with a leader.
        ontape.insert(id).unwrap();
        assert_eq!(ontape.song_title(), None);
    }

    #[test]
    fn import_reports_a_missing_folder() {
        let (_, ontape, _) = ontape();
        assert!(matches!(
            ontape.import_album("/no/such/album".into(), None),
            Err(OnTapeError::Import { .. })
        ));
    }

    #[test]
    fn maps_the_tape_in_the_deck() {
        let (_, ontape, id) = ontape();
        assert_eq!(ontape.tape_map(), None);
        ontape.insert(id).unwrap();
        let map = ontape.tape_map().unwrap();
        assert_eq!(map.side_len_ms, ontape.status().tape.unwrap().side_len_ms);
        let songs: Vec<_> = map.side_a.iter().filter_map(|s| s.song.as_ref()).collect();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].number, 1);
        assert!(
            map.side_a[0].song.is_none(),
            "the tape starts with a leader"
        );
        assert!(map.side_b.iter().all(|s| s.song.is_none()));
    }

    #[test]
    fn counts_the_song_under_the_head() {
        let (clock, ontape, id) = ontape();
        assert_eq!(ontape.song_number(), None);
        ontape.insert(id).unwrap();
        assert_eq!(ontape.song_number(), Some(0));
        ontape.play().unwrap();
        clock.advance(Duration::from_secs(20));
        ontape.tick();
        assert_eq!(ontape.song_number(), Some(1));
    }

    #[test]
    fn hubs_turn_as_the_tape_plays() {
        let (clock, ontape, id) = ontape();
        ontape.insert(id).unwrap();
        let start = ontape.status().tape.unwrap();
        assert_eq!(start.right_hub_angle, 0.0);
        ontape.play().unwrap();
        clock.advance(Duration::from_secs(20));
        ontape.tick();
        let later = ontape.status().tape.unwrap();
        assert!(later.left_hub_angle > start.left_hub_angle);
        assert!(later.right_hub_angle > start.right_hub_angle);
    }

    #[test]
    fn buttons_decide_like_the_other_apps() {
        assert_eq!(wind_press(DeckState::Playing), WindAction::Cue);
        assert_eq!(wind_press(DeckState::Stopped), WindAction::Wind);
        assert_eq!(play_pause(DeckState::Playing), Toggle::Stop);
        assert_eq!(
            play_pause(DeckState::Winding {
                direction: Direction::Forward
            }),
            Toggle::Play
        );
        assert_eq!(
            describe_event(DeckEvent::EndOfSide { side: Side::B }),
            "End of side B. Flip the tape to carry on."
        );
    }
}
