use std::time::Duration;

use ontape_core::{deck, library, store, tape, tape_map, transport};

pub(crate) fn ms(d: Duration) -> u64 {
    d.as_millis().try_into().unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Side {
    A,
    B,
}

impl From<tape::Side> for Side {
    fn from(s: tape::Side) -> Self {
        match s {
            tape::Side::A => Side::A,
            tape::Side::B => Side::B,
        }
    }
}

impl From<Side> for tape::Side {
    fn from(s: Side) -> Self {
        match s {
            Side::A => tape::Side::A,
            Side::B => tape::Side::B,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Direction {
    Forward,
    Backward,
}

impl From<tape::Direction> for Direction {
    fn from(d: tape::Direction) -> Self {
        match d {
            tape::Direction::Forward => Direction::Forward,
            tape::Direction::Backward => Direction::Backward,
        }
    }
}

impl From<Direction> for tape::Direction {
    fn from(d: Direction) -> Self {
        match d {
            Direction::Forward => tape::Direction::Forward,
            Direction::Backward => tape::Direction::Backward,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Cassette {
    C46,
    C60,
    C90,
    C120,
}

impl From<tape::Cassette> for Cassette {
    fn from(c: tape::Cassette) -> Self {
        match c {
            tape::Cassette::C46 => Cassette::C46,
            tape::Cassette::C60 => Cassette::C60,
            tape::Cassette::C90 => Cassette::C90,
            tape::Cassette::C120 => Cassette::C120,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TapeKind {
    Album,
    Mixtape,
}

impl From<tape::TapeKind> for TapeKind {
    fn from(k: tape::TapeKind) -> Self {
        match k {
            tape::TapeKind::Album => TapeKind::Album,
            tape::TapeKind::Mixtape => TapeKind::Mixtape,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DeckState {
    Empty,
    Stopped,
    Playing,
    /// Fast-forward or rewind.
    Winding {
        direction: Direction,
    },
    /// Cue or review: winding fast while the play button is down.
    Cueing {
        direction: Direction,
    },
}

impl From<deck::DeckState> for DeckState {
    fn from(s: deck::DeckState) -> Self {
        match s {
            deck::DeckState::Empty => DeckState::Empty,
            deck::DeckState::Stopped => DeckState::Stopped,
            deck::DeckState::Playing => DeckState::Playing,
            deck::DeckState::Winding(d) => DeckState::Winding {
                direction: d.into(),
            },
            deck::DeckState::Cueing(d) => DeckState::Cueing {
                direction: d.into(),
            },
        }
    }
}

impl From<DeckState> for deck::DeckState {
    fn from(s: DeckState) -> Self {
        match s {
            DeckState::Empty => deck::DeckState::Empty,
            DeckState::Stopped => deck::DeckState::Stopped,
            DeckState::Playing => deck::DeckState::Playing,
            DeckState::Winding { direction } => deck::DeckState::Winding(direction.into()),
            DeckState::Cueing { direction } => deck::DeckState::Cueing(direction.into()),
        }
    }
}

/// Something the deck did by itself, returned by `tick`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DeckEvent {
    /// Play or cue reached the end of this side and stopped.
    EndOfSide { side: Side },
    /// Fast-forward, rewind or review reached the end and stopped.
    WindFinished { direction: Direction },
}

impl From<deck::DeckEvent> for DeckEvent {
    fn from(e: deck::DeckEvent) -> Self {
        match e {
            deck::DeckEvent::EndOfSide(s) => DeckEvent::EndOfSide { side: s.into() },
            deck::DeckEvent::WindFinished(d) => DeckEvent::WindFinished {
                direction: d.into(),
            },
        }
    }
}

impl From<DeckEvent> for deck::DeckEvent {
    fn from(e: DeckEvent) -> Self {
        match e {
            DeckEvent::EndOfSide { side } => deck::DeckEvent::EndOfSide(side.into()),
            DeckEvent::WindFinished { direction } => {
                deck::DeckEvent::WindFinished(direction.into())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Source {
    Silence,
    Track { track_id: u64, offset_ms: u64 },
}

impl From<tape::Source> for Source {
    fn from(s: tape::Source) -> Self {
        match s {
            tape::Source::Silence => Source::Silence,
            tape::Source::Track { track, offset } => Source::Track {
                track_id: track.0,
                offset_ms: ms(offset),
            },
        }
    }
}

/// A tape on the shelf.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TapeSummary {
    pub id: i64,
    pub title: String,
    pub kind: TapeKind,
    pub cassette: Cassette,
    pub facing: Side,
    pub position_ms: u64,
}

impl From<store::TapeSummary> for TapeSummary {
    fn from(t: store::TapeSummary) -> Self {
        TapeSummary {
            id: t.id.0,
            title: t.title,
            kind: t.kind.into(),
            cassette: t.cassette.into(),
            facing: t.facing.into(),
            position_ms: ms(t.position),
        }
    }
}

/// An audio file to record with [`crate::OnTape::import_tracks`].
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ImportTrack {
    pub path: String,
    pub title: Option<String>,
}

/// A tape that an import put on the shelf.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RecordedTape {
    pub id: i64,
    pub title: String,
    pub cassette: Cassette,
    pub songs_a: u32,
    pub songs_b: u32,
}

impl From<library::RecordedTape> for RecordedTape {
    fn from(t: library::RecordedTape) -> Self {
        RecordedTape {
            id: t.id.0,
            title: t.title,
            cassette: t.cassette.into(),
            songs_a: count(t.songs[0]),
            songs_b: count(t.songs[1]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TapeStatus {
    pub id: i64,
    pub cassette: Cassette,
    pub facing: Side,
    /// Position on the side facing out.
    pub position_ms: u64,
    pub side_len_ms: u64,
    /// Tape speed relative to normal play (0 when stopped).
    pub speed: f64,
    /// What is under the head; `None` at the very end of the side.
    pub source: Option<Source>,
    /// Radii of the tape packs on the left and right reels, for drawing.
    pub left_reel_radius: f64,
    pub right_reel_radius: f64,
    /// How far the left and right hubs have turned, in radians, for drawing.
    pub left_hub_angle: f64,
    pub right_hub_angle: f64,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DeckStatus {
    pub state: DeckState,
    /// The three-digit counter reading.
    pub counter: u16,
    pub tape: Option<TapeStatus>,
}

impl From<deck::DeckStatus> for DeckStatus {
    fn from(s: deck::DeckStatus) -> Self {
        DeckStatus {
            state: s.state.into(),
            counter: s.counter,
            tape: s.tape.map(|t| {
                let (left_hub_angle, right_hub_angle) = t.reel_angles();
                TapeStatus {
                    id: t.id.0,
                    cassette: t.cassette.into(),
                    facing: t.facing.into(),
                    position_ms: ms(t.position),
                    side_len_ms: ms(t.side_len),
                    speed: t.speed,
                    source: t.source.map(Into::into),
                    left_reel_radius: t.reel_radii.0,
                    right_reel_radius: t.reel_radii.1,
                    left_hub_angle,
                    right_hub_angle,
                }
            }),
        }
    }
}

/// The song that should be coming out of the speakers, and from where.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AudibleTrack {
    pub track_id: u64,
    /// The audio file to play.
    pub path: String,
    pub title: Option<String>,
    /// Where in the file the head is.
    pub offset_ms: u64,
}

/// A song on a tape, as the tape bar shows it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Song {
    /// 1, 2, … on its side.
    pub number: u32,
    pub track_id: u64,
    pub title: Option<String>,
}

/// A stretch of one side: a song, or silence (leader, gap, blank tape).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Span {
    pub start_ms: u64,
    pub len_ms: u64,
    pub song: Option<Song>,
}

/// Both sides of a tape split into songs and silence, for the tape bar.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TapeMap {
    pub side_len_ms: u64,
    pub side_a: Vec<Span>,
    pub side_b: Vec<Span>,
}

impl From<&tape_map::TapeMap> for TapeMap {
    fn from(map: &tape_map::TapeMap) -> Self {
        let side = |side| {
            map.spans(side)
                .iter()
                .map(|span| Span {
                    start_ms: ms(span.start),
                    len_ms: ms(span.len),
                    song: span.song.as_ref().map(|song| Song {
                        number: count(song.number),
                        track_id: song.track.0,
                        title: song.title.clone(),
                    }),
                })
                .collect()
        };
        TapeMap {
            side_len_ms: ms(map.side_len()),
            side_a: side(tape::Side::A),
            side_b: side(tape::Side::B),
        }
    }
}

fn count(n: usize) -> u32 {
    n.try_into().unwrap_or(u32::MAX)
}

/// What pressing ◀◀ or ▶▶ does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum WindAction {
    /// Fast-forward or rewind; pressing again stops.
    Wind,
    /// While playing: cue or review until the button is let go.
    Cue,
}

/// What a play/pause toggle (media key, headset button) does. A tape has
/// no pause, so "pause" stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Toggle {
    Play,
    Stop,
}

#[uniffi::export]
pub fn wind_press(state: DeckState) -> WindAction {
    match transport::wind_press(state.into()) {
        transport::WindAction::Wind => WindAction::Wind,
        transport::WindAction::Cue => WindAction::Cue,
    }
}

#[uniffi::export]
pub fn play_pause(state: DeckState) -> Toggle {
    match transport::play_pause(state.into()) {
        transport::Toggle::Play => Toggle::Play,
        transport::Toggle::Stop => Toggle::Stop,
    }
}

/// What to tell the listener about something the deck did by itself.
#[uniffi::export]
pub fn describe_event(event: DeckEvent) -> String {
    transport::describe(event.into())
}

#[uniffi::export]
pub fn max_drift_ms() -> u64 {
    ms(ontape_core::player::MAX_DRIFT)
}
