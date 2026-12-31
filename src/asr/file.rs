//! Offline file transcription worker. Decodes with Symphonia, recognises with TinyASR's
//! `Transcription` (full-context pass, constant memory), reports progress, honours pause/cancel,
//! and stores the result in the database.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc,
    },
    time::Instant,
};

use super::{engine::Engine, AsrError};
use crate::{
    audio::decode::{decode_file, DecodedAudio},
    database::{NewTranscription, WordSpan},
};

#[derive(Debug, Clone)]
pub struct FileTask {
    pub path: PathBuf,
    /// `None` → detect with TinyLID when the file is processed.
    pub language: Option<String>,
    pub auto_detect: bool,
}

#[derive(Debug, Clone)]
pub enum FileEvent {
    /// The file was decoded; `audio` is shared with the playback component.
    Decoded { path: PathBuf, audio: Arc<DecodedAudio> },
    Progress { path: PathBuf, fraction: f32 },
    Status(String),
    Done { path: PathBuf, record_id: i64, lang: String, auto_detected: bool, text: String },
    Failed { path: PathBuf, message: String },
    Cancelled { path: PathBuf },
    /// All tasks finished; the worker is idle.
    Idle,
}

/// Gate used to pause/resume the worker between audio chunks.
#[derive(Default)]
pub struct PauseGate {
    paused: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

impl PauseGate {
    pub fn set(&self, paused: bool) {
        if let Ok(mut g) = self.paused.lock() {
            *g = paused;
            if !paused {
                self.cv.notify_all();
            }
        }
    }
    pub fn is_paused(&self) -> bool {
        self.paused.lock().map(|g| *g).unwrap_or(false)
    }

    /// Block while paused. Returns false if cancelled while waiting.
    pub fn wait(&self, cancel: &AtomicBool) -> bool {
        let mut g = match self.paused.lock() {
            Ok(g) => g,
            Err(_) => return !cancel.load(Ordering::Relaxed),
        };
        while *g {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            g = match self.cv.wait_timeout(g, std::time::Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(_) => return !cancel.load(Ordering::Relaxed),
            };
        }
        !cancel.load(Ordering::Relaxed)
    }
}

pub struct JobControl {
    pub cancel: Arc<AtomicBool>,
    pub gate: Arc<PauseGate>,
}

impl JobControl {
    pub fn new() -> Self {
        Self { cancel: Arc::new(AtomicBool::new(false)), gate: Arc::new(PauseGate::default()) }
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.gate.set(false);
    }
}

/// Process the queue sequentially. Runs on a worker thread.
pub fn run_queue(
    engine: Arc<Engine>,
    db: Arc<crate::database::Db>,
    tasks: Vec<FileTask>,
    control: JobControl,
    tx: Sender<FileEvent>,
) {
    let beam = engine.settings().beam.max(1);
    for task in tasks {
        if control.cancel.load(Ordering::Relaxed) {
            let _ = tx.send(FileEvent::Cancelled { path: task.path.clone() });
            continue;
        }
        let started = Instant::now();
        let path = task.path.clone();
        let cancel = control.cancel.clone();
        let result = decode_file(&path, &cancel, |f| {
            let _ = tx.send(FileEvent::Progress { path: path.clone(), fraction: f * 0.1 });
        });
        let audio = match result {
            Ok(a) => Arc::new(a),
            Err(e) => {
                let msg = e.to_string();
                tracing::warn!(file = %path.display(), error = %msg, "decode failed");
                let _ = tx.send(FileEvent::Failed { path, message: msg });
                continue;
            }
        };
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(FileEvent::Cancelled { path: path.clone() });
            continue;
        }
        let size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
        let _ = tx.send(FileEvent::Decoded { path: path.clone(), audio: audio.clone() });
        let _ = db.upsert_audio_file(&path.to_string_lossy(), &crate::audio::decode::file_label(&path), size, audio.duration_secs, &audio.format, audio.source_rate, audio.channels);

        // Language: explicit, or detected from the first 30 s of the file.
        let explicit = if task.auto_detect { None } else { task.language.clone() };
        let (lang, auto_detected) = match explicit {
            Some(l) => (l.clone(), false),
            None => {
                let _ = tx.send(FileEvent::Status(format!("Detecting language of {}", crate::audio::decode::file_label(&path))));
                let head = &audio.samples[..audio.samples.len().min(30 * 16_000)];
                match engine.detect_language(head) {
                    Ok((l, p)) => {
                        let _ = tx.send(FileEvent::Status(format!("Detected {} ({:.0}% confidence)", crate::language::display_name(&l), p * 100.0)));
                        (l, true)
                    }
                    Err(AsrError::LanguageNotDetected) => {
                        let _ = tx.send(FileEvent::Failed { path: path.clone(), message: "No speech found for language detection — choose a language in Live Voice Typing settings and retry".into() });
                        continue;
                    }
                    Err(e) => {
                        let _ = tx.send(FileEvent::Failed { path: path.clone(), message: e.to_string() });
                        continue;
                    }
                }
            }
        };
        let models = match engine.recognizer_for(&lang) {
            Ok((m, _)) => m,
            Err(e) => {
                let _ = tx.send(FileEvent::Failed { path: path.clone(), message: e.to_string() });
                continue;
            }
        };

        let session_id = db.start_session("file", Some(crate::language::by_code(&lang).map(|l| l.pack).unwrap_or("")), Some(&lang)).unwrap_or(0);
        let _ = tx.send(FileEvent::Status(format!("Transcribing {}", crate::audio::decode::file_label(&path))));
        let mut tr = match tinyasr::Transcription::new(&models, &lang, beam) {
            Ok(t) => t,
            Err(e) => {
                let _ = tx.send(FileEvent::Failed { path: path.clone(), message: AsrError::Model(e).to_string() });
                continue;
            }
        };
        let mut words: Vec<WordSpan> = Vec::new();
        let chunk = 16_000; // one second at a time
        let total = audio.samples.len();
        let mut aborted = false;
        for (i, block) in audio.samples.chunks(chunk).enumerate() {
            if !control.gate.wait(&control.cancel) {
                aborted = true;
                break;
            }
            tr.push(block);
            while let Some(ws) = tr.next() {
                words.extend(ws.iter().map(WordSpan::from_tiny));
            }
            let _ = tx.send(FileEvent::Progress { path: path.clone(), fraction: 0.1 + 0.9 * ((i + 1) * chunk).min(total) as f32 / total as f32 });
        }
        if aborted {
            let _ = db.end_session(session_id, "cancelled", 0.0, started.elapsed().as_secs_f64(), None);
            let _ = tx.send(FileEvent::Cancelled { path: path.clone() });
            continue;
        }
        tr.finish();
        while let Some(ws) = tr.next() {
            words.extend(ws.iter().map(WordSpan::from_tiny));
        }
        let text = WordSpan::join_text(&words);
        let rec = db.insert_transcription(&NewTranscription {
            name: crate::audio::decode::file_label(&path),
            kind: 1,
            lang: lang.clone(),
            auto_detected,
            words: words.clone(),
            duration_secs: audio.duration_secs,
            source_path: Some(path.to_string_lossy().to_string()),
            source_size: size,
            text: Some(text.clone()),
        });
        let wall = started.elapsed().as_secs_f64();
        let _ = db.end_session(session_id, if rec.is_ok() { "completed" } else { "failed" }, audio.duration_secs, wall, rec.as_ref().err().map(|e| e.to_string()).as_deref());
        match rec {
            Ok(r) => {
                tracing::info!(file = %path.display(), audio_secs = audio.duration_secs, wall_secs = wall, rtf = audio.duration_secs / wall.max(1e-6), words = words.len(), "file transcribed");
                let _ = tx.send(FileEvent::Progress { path: path.clone(), fraction: 1.0 });
                let _ = tx.send(FileEvent::Done { path: path.clone(), record_id: r.id, lang, auto_detected, text });
            }
            Err(e) => {
                let _ = tx.send(FileEvent::Failed { path: path.clone(), message: e.to_string() });
            }
        }
    }
    let _ = tx.send(FileEvent::Idle);
}

#[allow(dead_code)]
pub fn label(p: &Path) -> String {
    crate::audio::decode::file_label(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_gate_blocks_and_resumes() {
        let g = PauseGate::default();
        assert!(g.wait(&AtomicBool::new(false)));
        g.set(true);
        assert!(g.is_paused());
        std::thread::spawn(move || g.set(false));
        let t0 = Instant::now();
        assert!(PauseGate::default().wait(&AtomicBool::new(false)));
        // waiting on the shared gate
        let gate = Arc::new(PauseGate::default());
        gate.set(true);
        let g2 = gate.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(80));
            g2.set(false);
        });
        assert!(gate.wait(&AtomicBool::new(false)));
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn cancel_while_paused_returns_false() {
        let gate = Arc::new(PauseGate::default());
        gate.set(true);
        let cancel = Arc::new(AtomicBool::new(false));
        let (g, c) = (gate.clone(), cancel.clone());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            c.store(true, Ordering::Relaxed);
        });
        assert!(!g.wait(&cancel));
    }
}
