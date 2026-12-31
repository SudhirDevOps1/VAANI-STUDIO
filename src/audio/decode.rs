//! Audio file decoding with Symphonia (pure Rust: WAV, MP3, FLAC, OGG/Vorbis, M4A/AAC, PCM).
//!
//! Decoding is streamed packet by packet: each decoded buffer is down-mixed to mono and resampled
//! to 16 kHz immediately, so memory stays proportional to the output, never to the raw file.

use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Instant,
};

use symphonia::core::{
    audio::SampleBuffer,
    codecs::DecoderOptions,
    errors::Error as SymError,
    formats::FormatOptions,
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
};

use super::resample::{Resampler, to_mono};

pub const TARGET_RATE: u32 = 16_000;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported or corrupt audio file: {0}")]
    Format(String),
    #[error("the file contains no audio track")]
    NoAudio,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<SymError> for DecodeError {
    fn from(e: SymError) -> Self {
        DecodeError::Format(e.to_string())
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u32,
    pub source_rate: u32,
    pub duration_secs: f64,
    pub format: String,
    pub peaks: Vec<f32>,
}

impl DecodedAudio {
    /// Peaks resampled to `bars` buckets (max of each bucket).
    pub fn waveform(&self, bars: usize) -> Vec<f32> {
        if self.peaks.is_empty() || bars == 0 {
            return vec![0.0; bars];
        }
        let per = self.peaks.len() as f32 / bars as f32;
        (0..bars)
            .map(|b| {
                let a = (b as f32 * per) as usize;
                let z = (((b + 1) as f32 * per) as usize).min(self.peaks.len()).max(a + 1);
                self.peaks[a..z].iter().cloned().fold(0.0f32, f32::max)
            })
            .collect()
    }
}

pub const SUPPORTED_EXTENSIONS: &[&str] = &["wav", "mp3", "flac", "ogg", "oga", "m4a", "aac", "mp4", "opus"];

pub fn is_supported(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}

/// Decode a whole file to 16 kHz mono f32. Progress is reported through `on_progress` (0..1) when the
/// container knows the duration; cancellation is honoured between packets.
pub fn decode_file(path: &Path, cancel: &std::sync::atomic::AtomicBool, mut on_progress: impl FnMut(f32)) -> Result<DecodedAudio, DecodeError> {
    let started = Instant::now();
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut hint = Hint::new();
    hint.with_extension(&ext);
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())?;
    let mut format = probed.format;
    let track = format.default_track().and_then(|t| if t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL { Some(t) } else { None }).ok_or(DecodeError::NoAudio)?;
    let track_id = track.id;
    let source_rate = track.codec_params.sample_rate.unwrap_or(0);
    let channels = track.codec_params.channels.map(|c| c.count() as u32).unwrap_or(0);
    let codec_name = format_codecs().get_codec(track.codec_params.codec).map(|d| d.short_name.to_string()).unwrap_or_else(|| "audio".into());
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let total_frames = track.codec_params.n_frames;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut out = DecodedAudio { sample_rate: TARGET_RATE, source_rate, channels, format: codec_name, ..Default::default() };
    let mut running_peak = 0f32;
    let mut in_window = 0usize;
    let mut frames_done: u64 = 0;
    // One persistent resampler for the whole file keeps the filter state across packet boundaries.
    let mut resampler = (source_rate != TARGET_RATE && source_rate > 0).then(|| Resampler::new(source_rate, TARGET_RATE));
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(DecodeError::Format("cancelled".into()));
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue, // skip a corrupt frame, keep going
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let frames = decoded.frames();
        frames_done += frames as u64;
        let sb = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(frames as u64, spec));
        if sb.capacity() < frames {
            *sb = SampleBuffer::<f32>::new(frames as u64, spec);
        }
        sb.copy_interleaved_ref(decoded);
        let mono = to_mono(sb.samples(), spec.channels.count() as u16);
        // peaks per 250 ms in the *source* rate
        for s in &mono {
            let a = s.abs();
            if a > running_peak {
                running_peak = a;
            }
            in_window += 1;
            if in_window >= (source_rate as usize / 4).max(1) {
                out.peaks.push(running_peak);
                running_peak = 0.0;
                in_window = 0;
            }
        }
        match resampler.as_mut() {
            Some(r) => out.samples.extend(r.process(&mono)),
            None => out.samples.extend_from_slice(&mono),
        }
        if let Some(n) = total_frames.filter(|n| *n > 0) {
            on_progress((frames_done as f32 / n as f32).min(1.0));
        }
    }
    if running_peak > 0.0 {
        out.peaks.push(running_peak);
    }
    if let Some(r) = resampler.as_mut() {
        out.samples.extend(r.flush());
    }
    out.duration_secs = out.samples.len() as f64 / TARGET_RATE as f64;
    if out.samples.is_empty() {
        return Err(DecodeError::NoAudio);
    }
    tracing::debug!(file = %path.display(), secs = out.duration_secs, ms = started.elapsed().as_millis() as u64, "decoded audio");
    Ok(out)
}

fn format_codecs() -> &'static symphonia::core::codecs::CodecRegistry {
    symphonia::default::get_codecs()
}

/// Human readable file name helper used throughout the UI.
pub fn file_label(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string())
}

#[allow(dead_code)]
pub fn parent_of(path: &Path) -> PathBuf {
    path.parent().map(|p| p.to_path_buf()).unwrap_or_default()
}
