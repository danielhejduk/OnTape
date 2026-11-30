use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use crate::clock::Clock;
use crate::deck::Deck;
use crate::tape::{Cassette, Recording, Side, Source, Tape, TapeError, TapeId, TapeKind, TrackId};

const SCHEMA: &str = "
CREATE TABLE tapes (
    id        INTEGER PRIMARY KEY,
    title     TEXT    NOT NULL,
    kind      TEXT    NOT NULL CHECK (kind IN ('album', 'mixtape')),
    cassette  INTEGER NOT NULL,
    head_ns   INTEGER NOT NULL,
    facing    TEXT    NOT NULL CHECK (facing IN ('A', 'B'))
);
CREATE TABLE segments (
    tape_id   INTEGER NOT NULL REFERENCES tapes(id) ON DELETE CASCADE,
    side      INTEGER NOT NULL CHECK (side IN (0, 1)),
    idx       INTEGER NOT NULL,
    len_ns    INTEGER NOT NULL,
    track_id  INTEGER,
    offset_ns INTEGER NOT NULL,
    PRIMARY KEY (tape_id, side, idx)
);
CREATE TABLE tracks (
    id        INTEGER PRIMARY KEY,
    title     TEXT    NOT NULL,
    path      TEXT    NOT NULL
);
CREATE TABLE decks (
    slot          INTEGER PRIMARY KEY,
    tape_id       INTEGER REFERENCES tapes(id) ON DELETE SET NULL,
    counter_gear  REAL    NOT NULL,
    counter_value REAL    NOT NULL
);
";

/// The library's layout, kept in `PRAGMA user_version`. A database stamped
/// with any other number was made by another version of OnTape.
const FORMAT: i64 = 1;

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    NotFound(TapeId),
    Corrupt(String),
    /// The database's folder could not be created.
    Io(PathBuf, std::io::Error),
    /// Neither `XDG_DATA_HOME` nor `HOME` says where to keep the database.
    NoDataDir,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io(path, e) => write!(f, "{}: {e}", path.display()),
            StoreError::NoDataDir => {
                f.write_str("cannot locate data directory: set XDG_DATA_HOME or HOME")
            }
            StoreError::Sqlite(e) => write!(f, "database error: {e}"),
            StoreError::NotFound(id) => write!(f, "no tape#{}", id.0),
            StoreError::Corrupt(why) => write!(f, "corrupt data: {why}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Sqlite(e) => Some(e),
            StoreError::Io(_, e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

impl From<TapeError> for StoreError {
    fn from(e: TapeError) -> Self {
        StoreError::Corrupt(e.to_string())
    }
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeSummary {
    pub id: TapeId,
    pub title: String,
    pub kind: TapeKind,
    pub cassette: Cassette,
    pub facing: Side,
    pub position: Duration,
}

/// Default database location per the XDG Base Directory spec: `$XDG_DATA_HOME/ontape/ontape.db`,
/// or `$HOME/.local/share/ontape/ontape.db` when `XDG_DATA_HOME` is unset, empty, or relative.
pub fn default_db_path() -> Result<PathBuf> {
    let absolute = |var: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let data_home = match absolute("XDG_DATA_HOME") {
        Some(dir) => dir,
        None => absolute("HOME")
            .ok_or(StoreError::NoDataDir)?
            .join(".local/share"),
    };
    Ok(data_home.join("ontape").join("ontape.db"))
}

pub struct Store {
    conn: Connection,
    /// Where an unreadable library was moved before a new one was started.
    set_aside: Option<PathBuf>,
}

/// What is at a database path before it is opened.
enum Found {
    Nothing,
    Ours,
    Foreign,
}

impl Store {
    /// Opens the database at `path`, creating its folder first if needed.
    pub fn open_creating_dir(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| StoreError::Io(dir.to_owned(), e))?;
        }
        Store::open(path)
    }

    /// Opens the library at `path`. A file made by another version of OnTape
    /// (or not a library at all) is renamed to `<path>.old` and a new one started.
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref();
        let set_aside = match found_at(path)? {
            Found::Nothing | Found::Ours => None,
            Found::Foreign => Some(set_aside(path)?),
        };
        let conn = Connection::open(path)?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        let mut store = Store::init(conn)?;
        store.set_aside = set_aside;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Store> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let format: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if format != FORMAT {
            let tx = conn.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch(&format!("PRAGMA user_version = {FORMAT};"))?;
            tx.commit()?;
        }
        Ok(Store {
            conn,
            set_aside: None,
        })
    }

    /// Where an unreadable library was moved when this one was opened.
    pub fn set_aside(&self) -> Option<&Path> {
        self.set_aside.as_deref()
    }

    /// A sentence telling the user their old library was moved aside, if it was.
    pub fn set_aside_notice(&self) -> Option<String> {
        self.set_aside.as_ref().map(|path| {
            format!(
                "This library was made by another version of OnTape. It was set aside as {} and a new one started.",
                path.display()
            )
        })
    }

    // Tapes
    pub fn add_tape(&mut self, title: &str, tape: &Tape) -> Result<TapeId> {
        let tx = self.conn.transaction()?;
        let id = insert_tape(&tx, title, tape)?;
        tx.commit()?;
        Ok(id)
    }

    /// Adds an album's tracks and the tapes it was recorded onto, all or nothing.
    pub fn add_album(
        &mut self,
        tracks: &[NewTrack<'_>],
        tapes: &[(String, Tape)],
    ) -> Result<Vec<TapeId>> {
        let tx = self.conn.transaction()?;
        for track in tracks {
            insert_track(&tx, track.id, track.title, track.path)?;
        }
        let ids = tapes
            .iter()
            .map(|(title, tape)| insert_tape(&tx, title, tape))
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(ids)
    }

    pub fn update_tape(&mut self, id: TapeId, tape: &Tape) -> Result<()> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE tapes SET kind = ?2, cassette = ?3, head_ns = ?4, facing = ?5 WHERE id = ?1",
            params![
                id.0,
                kind_to_sql(tape.kind()),
                tape.cassette().total_minutes() as i64,
                to_ns(tape.head()),
                side_to_sql(tape.facing())
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(id));
        }
        tx.execute("DELETE FROM segments WHERE tape_id = ?1", params![id.0])?;
        insert_segments(&tx, id, tape)?;
        delete_unused_tracks(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_position(&self, id: TapeId, tape: &Tape) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE tapes SET head_ns = ?2, facing = ?3 WHERE id = ?1",
            params![id.0, to_ns(tape.head()), side_to_sql(tape.facing())],
        )?;
        if changed == 0 {
            Err(StoreError::NotFound(id))
        } else {
            Ok(())
        }
    }

    pub fn load_tape(&self, id: TapeId) -> Result<Tape> {
        let (kind, cassette, head, facing): (String, i64, i64, String) = self
            .conn
            .query_row(
                "SELECT kind, cassette, head_ns, facing FROM tapes WHERE id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?
            .ok_or(StoreError::NotFound(id))?;
        let cassette = cassette_from_sql(cassette)?;

        let mut pieces: [Vec<(Duration, Source)>; 2] = [Vec::new(), Vec::new()];
        let mut stmt = self.conn.prepare(
            "SELECT side, len_ns, track_id, offset_ns FROM segments WHERE tape_id = ?1 ORDER BY side, idx",
        )?;
        let rows = stmt.query_map(params![id.0], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (side, len, track, offset) = row?;
            let side = usize::try_from(side)
                .ok()
                .filter(|&s| s < 2)
                .ok_or_else(|| corrupt("bad side"))?;
            let source = match track {
                None => Source::Silence,
                Some(track) => Source::Track {
                    track: track_from_sql(track)?,
                    offset: from_ns(offset)?,
                },
            };
            pieces[side].push((from_ns(len)?, source));
        }

        let len = cassette.side_len();
        let [a, b] = pieces;
        let sides = [
            Recording::try_from_pieces(len, a)?,
            Recording::try_from_pieces(len, b)?,
        ];
        Ok(Tape::from_parts(
            kind_from_sql(&kind)?,
            cassette,
            sides,
            from_ns(head)?,
            side_from_sql(&facing)?,
        )?)
    }

    pub fn tape_title(&self, id: TapeId) -> Result<String> {
        self.conn
            .query_row(
                "SELECT title FROM tapes WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound(id))
    }

    pub fn list_tapes(&self) -> Result<Vec<TapeSummary>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, title, kind, cassette, head_ns, facing FROM tapes ORDER by id")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        let mut tapes = Vec::new();
        for row in rows {
            let (id, title, kind, cassette, head, facing) = row?;
            let cassette = cassette_from_sql(cassette)?;
            let facing = side_from_sql(&facing)?;
            let head = from_ns(head)?;
            let position = match facing {
                Side::A => head,
                Side::B => cassette.side_len().saturating_sub(head),
            };
            tapes.push(TapeSummary {
                id: TapeId(id),
                title,
                kind: kind_from_sql(&kind)?,
                cassette,
                facing,
                position,
            });
        }
        Ok(tapes)
    }

    pub(crate) fn delete_tape(&self, id: TapeId) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute("DELETE FROM tapes WHERE id = ?1", params![id.0])?;
        if changed == 0 {
            return Err(StoreError::NotFound(id));
        }
        delete_unused_tracks(&tx)?;
        tx.commit()?;
        Ok(())
    }

    // Tracks
    pub fn new_track_ids(&self, count: usize) -> Result<Vec<TrackId>> {
        let highest: Option<i64> = self.conn.query_row(
            "SELECT MAX(id) FROM (SELECT MAX(id) AS id FROM tracks UNION ALL SELECT MAX(track_id) FROM segments)", 
        [], |row| row.get(0),
        )?;
        let first = match highest {
            Some(id) => track_from_sql(id)?.0 + 1,
            None => 1,
        };

        Ok((first..).take(count).map(TrackId).collect())
    }
    /// Records where the audio for `id` lives, replacing any earlier entry.
    pub fn add_track(&self, id: TrackId, title: &str, path: &Path) -> Result<()> {
        insert_track(&self.conn, id, title, path)
    }

    /// The audio file for `id`, or `None` for tracks without one (e.g. from `album`).
    pub fn track_path(&self, id: TrackId) -> Result<Option<PathBuf>> {
        let path: Option<String> = self
            .conn
            .query_row(
                "SELECT path FROM tracks WHERE id = ?1",
                params![track_to_sql(id)?],
                |row| row.get(0),
            )
            .optional()?;
        Ok(path.map(PathBuf::from))
    }

    pub fn track_title(&self, id: TrackId) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT title FROM tracks WHERE id = ?1",
                params![track_to_sql(id)?],
                |row| row.get(0),
            )
            .optional()?)
    }

    // Decks
    pub fn save_deck(&self, slot: u8, deck: &Deck) -> Result<()> {
        let tape_id = deck.tape().map(|(id, _)| id.0);
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO decks (slot, tape_id, counter_gear, counter_value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (slot) DO UPDATE SET
                tape_id = excluded.tape_id,
                counter_gear = excluded.counter_gear,
                counter_value = excluded.counter_value",
            params![slot, tape_id, deck.counter_gear(), deck.counter_value()],
        )?;
        if let Some((id, tape)) = deck.tape() {
            self.save_position(id, tape)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_deck(&self, slot: u8, clock: Arc<dyn Clock>) -> Result<Deck> {
        let saved: Option<(Option<i64>, f64, f64)> = self
            .conn
            .query_row(
                "SELECT tape_id, counter_gear, counter_value FROM decks WHERE slot = ?1",
                params![slot],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((tape_id, gear, value)) = saved else {
            return Ok(Deck::new(clock));
        };
        let tape = match tape_id.map(TapeId) {
            Some(id) => match self.load_tape(id) {
                Ok(tape) => Some((id, tape)),
                // A tape that cannot be read back should not keep the deck from opening.
                Err(StoreError::Corrupt(_) | StoreError::NotFound(_)) => {
                    return Ok(Deck::new(clock));
                }
                Err(e) => return Err(e),
            },
            None => None,
        };
        Ok(Deck::restore(clock, tape, gear, value))
    }

    /// Makes saving the deck fail, by moving its table away.
    #[cfg(test)]
    pub(crate) fn break_saving(&self) {
        self.conn
            .execute_batch("ALTER TABLE decks RENAME TO decks_away;")
            .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn mend_saving(&self) {
        self.conn
            .execute_batch("ALTER TABLE decks_away RENAME TO decks;")
            .unwrap();
    }
}

/// A track to add to the library along with an album.
#[derive(Clone, Copy, Debug)]
pub struct NewTrack<'a> {
    pub id: TrackId,
    pub title: &'a str,
    pub path: &'a Path,
}

/// Looks at the file at `path` without changing it.
fn found_at(path: &Path) -> Result<Found> {
    if !path.exists() {
        return Ok(Found::Nothing);
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let looked = (|| -> rusqlite::Result<Found> {
        let tables: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )?;
        let format: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(match (tables, format) {
            (0, 0) => Found::Nothing,
            (_, FORMAT) => Found::Ours,
            _ => Found::Foreign,
        })
    })();
    match looked {
        Ok(found) => Ok(found),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::NotADatabase =>
        {
            Ok(Found::Foreign)
        }
        Err(e) => Err(e.into()),
    }
}

/// Renames the library at `path` (and its WAL files) to `<path>.old`.
fn set_aside(path: &Path) -> Result<PathBuf> {
    let with = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let io = |p: &Path| {
        let p = p.to_owned();
        move |e| StoreError::Io(p, e)
    };
    for (live, old) in [("-wal", ".old-wal"), ("-shm", ".old-shm")] {
        let (live, old) = (with(live), with(old));
        if live.exists() {
            std::fs::rename(&live, &old).map_err(io(&live))?;
        } else if old.exists() {
            // Left over from an earlier set-aside: it does not belong to the new `.old`.
            std::fs::remove_file(&old).map_err(io(&old))?;
        }
    }
    let old = with(".old");
    std::fs::rename(path, &old).map_err(io(path))?;
    Ok(old)
}

fn insert_tape(conn: &Connection, title: &str, tape: &Tape) -> Result<TapeId> {
    conn.execute(
        "INSERT INTO tapes (title, kind, cassette, head_ns, facing) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            title,
            kind_to_sql(tape.kind()),
            tape.cassette().total_minutes() as i64,
            to_ns(tape.head()),
            side_to_sql(tape.facing())
        ],
    )?;
    let id = TapeId(conn.last_insert_rowid());
    insert_segments(conn, id, tape)?;
    Ok(id)
}

/// Records where the audio for `id` lives.
fn insert_track(conn: &Connection, id: TrackId, title: &str, path: &Path) -> Result<()> {
    let path = path
        .to_str()
        .ok_or_else(|| corrupt("track path is not valid UTF-8"))?;
    conn.execute(
        "INSERT INTO tracks (id, title, path) VALUES (?1, ?2, ?3)",
        params![track_to_sql(id)?, title, path],
    )?;
    Ok(())
}

fn delete_unused_tracks(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM tracks WHERE id NOT IN (SELECT track_id FROM segments WHERE track_id IS NOT NULL)",
        [],
    )?;
    Ok(())
}

fn insert_segments(conn: &Connection, id: TapeId, tape: &Tape) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO segments (tape_id, side, idx, len_ns, track_id, offset_ns) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for side in [Side::A, Side::B] {
        for (idx, seg) in tape.recording(side).segments().iter().enumerate() {
            let (track, offset) = match seg.source {
                Source::Silence => (None, 0),
                Source::Track { track, offset } => (Some(track_to_sql(track)?), to_ns(offset)),
            };
            stmt.execute(params![
                id.0,
                side.index() as i64,
                idx as i64,
                to_ns(seg.len),
                track,
                offset
            ])?;
        }
    }
    Ok(())
}

fn corrupt(why: &str) -> StoreError {
    StoreError::Corrupt(why.to_owned())
}

fn to_ns(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

fn from_ns(ns: i64) -> Result<Duration> {
    u64::try_from(ns)
        .map(Duration::from_nanos)
        .map_err(|_| corrupt("negative time"))
}

fn track_to_sql(track: TrackId) -> Result<i64> {
    i64::try_from(track.0).map_err(|_| corrupt("track id too large to store"))
}

fn track_from_sql(track: i64) -> Result<TrackId> {
    u64::try_from(track)
        .map(TrackId)
        .map_err(|_| corrupt("negative track id"))
}

fn kind_to_sql(kind: TapeKind) -> &'static str {
    match kind {
        TapeKind::Album => "album",
        TapeKind::Mixtape => "mixtape",
    }
}

fn kind_from_sql(kind: &str) -> Result<TapeKind> {
    match kind {
        "album" => Ok(TapeKind::Album),
        "mixtape" => Ok(TapeKind::Mixtape),
        _ => Err(corrupt("unknown tape kind")),
    }
}

fn side_to_sql(side: Side) -> &'static str {
    match side {
        Side::A => "A",
        Side::B => "B",
    }
}

fn side_from_sql(side: &str) -> Result<Side> {
    match side {
        "A" => Ok(Side::A),
        "B" => Ok(Side::B),
        _ => Err(corrupt("unknown side")),
    }
}

fn cassette_from_sql(minutes: i64) -> Result<Cassette> {
    Cassette::ALL
        .into_iter()
        .find(|c| c.total_minutes() as i64 == minutes)
        .ok_or_else(|| corrupt("unknown cassette length"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::tape::{LayoutOptions, TrackInfo, layout_album};

    fn album() -> Tape {
        let tracks: Vec<_> = (0..4)
            .map(|i| TrackInfo {
                id: TrackId(i),
                len: Duration::from_secs(200 + i),
            })
            .collect();
        layout_album(&tracks, &LayoutOptions::default())
            .unwrap()
            .remove(0)
    }

    #[test]
    fn album_round_trips_exactly() {
        let mut store = Store::open_in_memory().unwrap();
        let mut tape = album();
        tape.set_position(Duration::from_millis(123_456));
        tape.flip();
        let id = store.add_tape("Test", &tape).unwrap();
        assert_eq!(store.load_tape(id).unwrap(), tape);
        assert_eq!(store.tape_title(id).unwrap(), "Test");
    }

    #[test]
    fn update_tape_rewrites_recording() {
        let mut store = Store::open_in_memory().unwrap();
        let mut tape = Tape::blank(Cassette::C46);
        let id = store.add_tape("Mix", &tape).unwrap();
        tape.record(
            Duration::from_secs(30),
            Source::Track {
                track: TrackId(9),
                offset: Duration::ZERO,
            },
        )
        .unwrap();
        store.update_tape(id, &tape).unwrap();
        assert_eq!(store.load_tape(id).unwrap(), tape);
    }

    #[test]
    fn save_position_only_moves_head() {
        let mut store = Store::open_in_memory().unwrap();
        let mut tape = album();
        let id = store.add_tape("Test", &tape).unwrap();
        tape.set_position(Duration::from_secs(90));
        store.save_position(id, &tape).unwrap();
        assert_eq!(store.load_tape(id).unwrap(), tape);
    }

    #[test]
    fn list_and_delete() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store.add_tape("A", &Tape::blank(Cassette::C60)).unwrap();
        let b = store.add_tape("B", &album()).unwrap();
        let list = store.list_tapes().unwrap();
        assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), vec![a, b]);
        assert_eq!(list[1].kind, TapeKind::Album);
        store.delete_tape(a).unwrap();
        assert!(matches!(store.load_tape(a), Err(StoreError::NotFound(_))));
        assert!(matches!(store.delete_tape(a), Err(StoreError::NotFound(_))));
        assert_eq!(store.list_tapes().unwrap().len(), 1);
    }

    #[test]
    fn unsaved_deck_slot_is_empty() {
        let store = Store::open_in_memory().unwrap();
        let deck = store.load_deck(0, Arc::new(ManualClock::new())).unwrap();
        assert!(deck.is_empty());
    }

    #[test]
    fn deck_round_trips_and_delete_empties_it() {
        let mut store = Store::open_in_memory().unwrap();
        let clock = Arc::new(ManualClock::new());
        let id = store.add_tape("Test", &album()).unwrap();
        let mut deck = Deck::new(clock.clone());
        deck.insert(id, store.load_tape(id).unwrap()).unwrap();
        deck.play().unwrap();
        clock.advance(Duration::from_secs(100));
        deck.stop().unwrap();
        store.save_deck(0, &deck).unwrap();

        let back = store.load_deck(0, clock.clone()).unwrap();
        assert_eq!(back.position(), Some(Duration::from_secs(100)));
        assert_eq!(back.counter_reading(), deck.counter_reading());

        drop(deck);
        let mut deck = store.load_deck(0, clock.clone()).unwrap();
        deck.eject().unwrap();
        store.save_deck(0, &deck).unwrap();
        store.delete_tape(id).unwrap();
        assert!(store.load_deck(0, clock).unwrap().is_empty());
    }

    #[test]
    fn corrupt_segments_are_reported() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store.add_tape("Test", &album()).unwrap();
        store
            .conn
            .execute(
                "DELETE FROM segments WHERE tape_id = ?1 AND idx = 0",
                params![id.0],
            )
            .unwrap();
        assert!(matches!(store.load_tape(id), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn tracks_remember_their_files() {
        let store = Store::open_in_memory().unwrap();
        let id = TrackId(7);
        assert_eq!(store.track_path(id).unwrap(), None);
        store
            .add_track(id, "Song", Path::new("/music/song.ogg"))
            .unwrap();
        assert_eq!(
            store.track_path(id).unwrap(),
            Some(PathBuf::from("/music/song.ogg"))
        );
        assert_eq!(store.track_title(id).unwrap().as_deref(), Some("Song"));
    }
    #[test]
    fn new_track_ids_start_at_one_and_are_distinct() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(
            store.new_track_ids(3).unwrap(),
            [TrackId(1), TrackId(2), TrackId(3)]
        );
    }

    #[test]
    fn new_track_ids_skip_ids_in_use() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .add_track(TrackId(7), "Song", Path::new("/music/song.ogg"))
            .unwrap();
        assert_eq!(store.new_track_ids(1).unwrap(), [TrackId(8)]);

        // A made-up track has no row in `tracks`, only in a tape's segments.
        let mut tape = Tape::blank(Cassette::C46);
        tape.record(
            Duration::from_secs(30),
            Source::Track {
                track: TrackId(20),
                offset: Duration::ZERO,
            },
        )
        .unwrap();
        store.add_tape("Mix", &tape).unwrap();
        assert_eq!(store.new_track_ids(2).unwrap(), [TrackId(21), TrackId(22)]);
    }

    #[test]
    fn adding_a_track_twice_fails() {
        let store = Store::open_in_memory().unwrap();
        store
            .add_track(TrackId(1), "One", Path::new("/music/1.ogg"))
            .unwrap();
        assert!(
            store
                .add_track(TrackId(1), "Other", Path::new("/music/other.ogg"))
                .is_err()
        );
        assert_eq!(
            store.track_path(TrackId(1)).unwrap(),
            Some(PathBuf::from("/music/1.ogg"))
        );
    }

    #[test]
    fn file_database_survives_reopen() {
        let dir = std::env::temp_dir().join(format!("ontape-store-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);
        let tape = album();
        let id = Store::open(&path).unwrap().add_tape("Kept", &tape).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.load_tape(id).unwrap(), tape);
        assert!(store.set_aside().is_none());
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ontape-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_library_is_stamped_with_its_format() {
        let store = Store::open_in_memory().unwrap();
        let format: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(format, FORMAT);
    }

    #[test]
    fn a_library_from_another_version_is_set_aside() {
        let dir = scratch("foreign");
        let path = dir.join("ontape.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tapes (id INTEGER PRIMARY KEY); PRAGMA user_version = 7;",
            )
            .unwrap();
        }
        let mut store = Store::open(&path).unwrap();
        let old = dir.join("ontape.db.old");
        assert_eq!(store.set_aside(), Some(old.as_path()));
        assert!(store.set_aside_notice().unwrap().contains("ontape.db.old"));
        assert!(old.exists());
        store.add_tape("New", &album()).unwrap();
        drop(store);

        let store = Store::open(&path).unwrap();
        assert!(store.set_aside().is_none());
        assert_eq!(store.list_tapes().unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tables_without_a_stamp_are_set_aside() {
        let dir = scratch("unstamped");
        let path = dir.join("ontape.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE tapes (id INTEGER PRIMARY KEY);")
            .unwrap();
        assert!(Store::open(&path).unwrap().set_aside().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_a_database_is_set_aside() {
        let dir = scratch("notadb");
        let path = dir.join("ontape.db");
        std::fs::write(&path, vec![b'x'; 4096]).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.set_aside().is_some());
        assert_eq!(
            std::fs::read(dir.join("ontape.db.old")).unwrap(),
            vec![b'x'; 4096]
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_file_becomes_a_library() {
        let dir = scratch("empty");
        let path = dir.join("ontape.db");
        std::fs::write(&path, b"").unwrap();
        assert!(Store::open(&path).unwrap().set_aside().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_album_is_added_all_or_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let one = NewTrack {
            id: TrackId(1),
            title: "One",
            path: Path::new("/music/1.ogg"),
        };
        // The second track reuses an id, so the whole album fails.
        let twin = NewTrack {
            title: "Two",
            ..one
        };
        assert!(
            store
                .add_album(&[one, twin], &[("Album".to_owned(), album())])
                .is_err()
        );
        assert!(store.list_tapes().unwrap().is_empty());
        assert_eq!(store.track_path(TrackId(1)).unwrap(), None);

        let ids = store
            .add_album(&[one], &[("Album".to_owned(), album())])
            .unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(store.tape_title(ids[0]).unwrap(), "Album");
    }

    #[test]
    fn a_deck_whose_tape_is_unreadable_opens_empty() {
        let mut store = Store::open_in_memory().unwrap();
        let clock = Arc::new(ManualClock::new());
        let id = store.add_tape("Test", &album()).unwrap();
        let mut deck = Deck::new(clock.clone());
        deck.insert(id, store.load_tape(id).unwrap()).unwrap();
        store.save_deck(0, &deck).unwrap();
        store
            .conn
            .execute(
                "DELETE FROM segments WHERE tape_id = ?1 AND idx = 0",
                params![id.0],
            )
            .unwrap();
        assert!(store.load_deck(0, clock).unwrap().is_empty());
    }
}
