//! Decoding audio files into a rodio `Source`, using Symphonia plus libopus
//! (Symphonia has no Opus decoder of its own).

use std::fmt;
use std::fs::File;
use std::io;
use std::num::NonZero;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

#[derive(Debug)]
pub enum AudioError {
    Open(PathBuf, std::io::Error),
    Decode(PathBuf, SymphoniaError),
    NoAudio(PathBuf),
    UnknownLength(PathBuf),
    Crashed(PathBuf),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Open(p, e) => write!(f, "{}: {e}", p.display()),
            AudioError::Decode(p, e) => write!(f, "{}: {e}", p.display()),
            AudioError::NoAudio(p) => write!(f, "{}: no playable audio track", p.display()),
            AudioError::UnknownLength(p) => {
                write!(f, "{}: cannot tell how long it is", p.display())
            }
            AudioError::Crashed(p) => {
                write!(
                    f,
                    "{}: the file is damaged and cannot be played",
                    p.display()
                )
            }
        }
    }
}

impl std::error::Error for AudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AudioError::Open(_, e) => Some(e),
            AudioError::Decode(_, e) => Some(e),
            AudioError::NoAudio(_) | AudioError::UnknownLength(_) | AudioError::Crashed(_) => None,
        }
    }
}

/// A failure met while a source plays on the audio thread, kept for the player to report.
#[derive(Clone, Debug, Default)]
pub struct ReadFailure(Arc<Mutex<Option<AudioError>>>);

impl ReadFailure {
    pub fn take(&self) -> Option<AudioError> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set(&self, error: AudioError) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    }
}

/// Where a track's path is a `content://` URI rather than a file (Android's
/// storage picker hands those out), this opens it.
type FileOpener = dyn Fn(&str) -> io::Result<File> + Send + Sync;

static FILE_OPENER: RwLock<Option<Box<FileOpener>>> = RwLock::new(None);

/// Sets how `content://` URIs are opened, for the whole process. Without
/// one, such tracks fail to open.
pub fn set_file_opener(opener: impl Fn(&str) -> io::Result<File> + Send + Sync + 'static) {
    *FILE_OPENER.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(opener));
}

/// Opens a track's audio, by the file opener for a `content://` URI and
/// from the file system otherwise.
pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    let Some(uri) = path.to_str().filter(|p| p.starts_with("content://")) else {
        return File::open(path);
    };
    match &*FILE_OPENER.read().unwrap_or_else(|e| e.into_inner()) {
        Some(open) => open(uri),
        None => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no way to open content:// URIs here",
        )),
    }
}

fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
        registry
    })
}

fn to_std(time: Time) -> Duration {
    Duration::from_secs_f64(time.as_secs_f64().max(0.0))
}

/// An audio file decoded on the fly, as interleaved `f32` samples.
pub struct FileSource {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    len: Option<Duration>,
    rate: SampleRate,
    channels: ChannelCount,
    buf: Vec<f32>,
    pos: usize,
    /// Interleaved samples still to drop after an accurate seek landed early.
    skip: usize,
    failure: ReadFailure,
}

impl FileSource {
    pub fn open(path: &Path) -> Result<FileSource, AudioError> {
        let err = |e| AudioError::Decode(path.to_owned(), e);
        let file = open_file(path).map_err(|e| AudioError::Open(path.to_owned(), e))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(err)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| AudioError::NoAudio(path.to_owned()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| AudioError::NoAudio(path.to_owned()))?;
        let decoder = codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(err)?;

        let len = match (track.time_base, track.duration) {
            (Some(tb), Some(dur)) => tb.calc_duration(dur).map(to_std),
            _ => None,
        }
        .or_else(|| {
            let frames = track.num_frames?;
            let rate = params.sample_rate.filter(|&rate| rate > 0)?;
            Some(Duration::from_secs_f64(frames as f64 / rate as f64))
        });

        let mut source = FileSource {
            path: path.to_owned(),
            track_id: track.id,
            time_base: track.time_base,
            format,
            decoder,
            len,
            rate: NonZero::new(44_100).unwrap(),
            channels: NonZero::new(2).unwrap(),
            buf: Vec::new(),
            pos: 0,
            skip: 0,
            failure: ReadFailure::default(),
        };
        // Decode the first packet up front: it tells the real output rate and channel count.
        if !source.refill() {
            return Err(source
                .failure
                .take()
                .unwrap_or_else(|| AudioError::NoAudio(path.to_owned())));
        }
        Ok(source)
    }

    /// A handle on the error that ends playback early, if one does.
    pub fn failure(&self) -> ReadFailure {
        self.failure.clone()
    }

    /// Ends the stream. A file that just stops short ends quietly; anything else is recorded.
    fn fail(&mut self, error: SymphoniaError) -> bool {
        let cut_short = matches!(&error, SymphoniaError::IoError(e) if e.kind() == io::ErrorKind::UnexpectedEof);
        if !cut_short {
            self.failure
                .set(AudioError::Decode(self.path.clone(), error));
        }
        false
    }

    pub fn len(&self) -> Result<Duration, AudioError> {
        self.len
            .ok_or_else(|| AudioError::UnknownLength(self.path.clone()))
    }

    /// Decodes the next packet into `buf`. Returns `false` at the end of the
    /// stream. A decoder that panics on a damaged file ends the stream too.
    fn refill(&mut self) -> bool {
        match catch_unwind(AssertUnwindSafe(|| self.decode_next())) {
            Ok(more) => more,
            Err(_) => {
                self.buf.clear();
                self.pos = 0;

                self.failure.set(AudioError::Crashed(self.path.clone()));
                false
            }
        }
    }

    fn decode_next(&mut self) -> bool {
        self.buf.clear();
        self.pos = 0;
        while self.buf.is_empty() {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return false,
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return self.fail(e),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(SymphoniaError::DecodeError(_)) => continue, // a damaged packet: skip it
                Err(e) => return self.fail(e),
            };
            let spec = decoded.spec();
            if let (Some(rate), Some(channels)) = (
                NonZero::new(spec.rate()),
                NonZero::new(spec.channels().count() as u16),
            ) {
                self.rate = rate;
                self.channels = channels;
            }
            self.buf.resize(decoded.samples_interleaved(), 0.0);
            decoded.copy_to_slice_interleaved(&mut self.buf);

            let dropped = self.skip.min(self.buf.len());
            self.buf.drain(..dropped);
            self.skip -= dropped;
        }
        true
    }

    fn time_of(&self, ts: Timestamp) -> Option<Duration> {
        self.time_base?.calc_time(ts).map(to_std)
    }
}

impl Iterator for FileSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.buf.len() && !self.refill() {
            return None;
        }
        let sample = self.buf[self.pos];
        self.pos += 1;
        Some(sample)
    }
}

impl Source for FileSource {
    fn current_span_len(&self) -> Option<usize> {
        // Rate and channel count are fixed for the whole file.
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.len
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let time = Time::try_from_secs_f64(pos.as_secs_f64()).ok_or_else(|| {
            SeekError::Other(Arc::new(std::io::Error::other(
                "seek position out of range",
            )))
        })?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| SeekError::Other(Arc::new(e)))?;
        self.decoder.reset();
        self.buf.clear();
        self.pos = 0;
        // The reader lands on a packet at or before the target; drop the samples in between.
        self.skip = match (
            self.time_of(seeked.required_ts),
            self.time_of(seeked.actual_ts),
        ) {
            (Some(want), Some(got)) if want > got => {
                (want - got)
                    .as_secs_f64()
                    .mul_add(self.rate.get() as f64, 0.5) as usize
                    * self.channels.get() as usize
            }
            _ => 0,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Writes one second of silence as a 16-bit mono WAV file.
    fn write_wav(path: &Path) {
        let rate: u32 = 8_000;
        let data_len = rate * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        File::create(path).unwrap().write_all(&wav).unwrap();
    }

    #[test]
    fn a_song_that_plays_to_its_end_reports_no_failure() {
        let dir = std::env::temp_dir().join(format!("ontape-audio-end-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("song.wav");
        write_wav(&file);

        let source = FileSource::open(&file).unwrap();
        let failure = source.failure();
        assert_eq!(source.count(), 8_000);
        assert!(failure.take().is_none());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_cut_short_ends_quietly() {
        let dir = std::env::temp_dir().join(format!("ontape-audio-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("song.wav");
        write_wav(&file);
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, &whole[..whole.len() - 8_000]).unwrap();

        let source = FileSource::open(&file).unwrap();
        let failure = source.failure();
        let played = source.count();
        assert!(played > 0 && played <= 4_000);
        assert!(failure.take().is_none());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_read_failure_is_handed_over_once() {
        let failure = ReadFailure::default();
        assert!(failure.take().is_none());
        failure.set(AudioError::Crashed("song.ogg".into()));
        assert!(matches!(failure.take(), Some(AudioError::Crashed(_))));
        assert!(failure.take().is_none());
    }

    #[test]
    fn opens_content_uris_through_the_file_opener() {
        let dir = std::env::temp_dir().join(format!("ontape-audio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("song.wav");
        write_wav(&file);

        // A plain path is read from the file system.
        let len = FileSource::open(&file).unwrap().len().unwrap();
        assert_eq!(len, Duration::from_secs(1));

        let target = file.clone();
        set_file_opener(move |uri| {
            assert_eq!(uri, "content://media/song/1");
            File::open(&target)
        });
        let source = FileSource::open(Path::new("content://media/song/1")).unwrap();
        assert_eq!(source.len().unwrap(), Duration::from_secs(1));

        std::fs::remove_dir_all(dir).unwrap();
    }
}
