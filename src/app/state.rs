//! Non-UI application state shared by the UI thread and worker threads.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicI32, Ordering},
        mpsc::{Sender, SyncSender},
        Arc, Mutex,
    },
    time::Instant,
};

use crate::{
    asr::{file::JobControl, LiveCommand},
    audio::decode::DecodedAudio,
    database::{Db, WordSpan},
    models::{ModelError, ModelStore},
    performance::Monitor,
    settings::Settings,
    asr::Engine,
};

/// Everything a worker thread can report back to the UI.
pub enum AppEvent {
    Live(crate::asr::LiveEvent),
    /// The microphone disappeared or failed (reported by the audio thread).
    LiveCaptureError(String),
    File(crate::asr::FileEvent),
    Download { id: String, result: Result<(), ModelError> },
    Verified { id: String, result: Result<(), ModelError> },
}

pub use crate::transcription::QueueItem;

#[derive(Default)]
pub struct EditorState {
    pub record_id: Option<i64>,
    pub title: String,
    pub lang: String,
    pub meta: String,
    pub words: Vec<WordSpan>,
    pub dirty: bool,
    /// Text snapshots for undo/redo, bounded.
    pub undo: Vec<String>,
    pub redo: Vec<String>,
    /// True while the application itself sets the text, so edits are not recorded as user edits.
    pub applying: bool,
    pub last_snapshot: Option<Instant>,
    pub search_pos: usize,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum LivePhase {
    Idle,
    Running,
}

pub struct LiveState {
    pub phase: LivePhase,
    pub cmd: Option<Sender<LiveCommand>>,
    /// Sender shared with the capture thread; cloned on every device switch.
    pub audio_tx: Option<SyncSender<Vec<f32>>>,
    pub started: Instant,
    pub final_text: String,
    pub partial_text: String,
    pub words: Vec<WordSpan>,
    pub lang: String,
    pub auto_detected: bool,
    pub saved_record: Option<i64>,
    pub recorded_secs: f64,
    pub paused: bool,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            phase: LivePhase::Idle,
            cmd: None,
            audio_tx: None,
            started: Instant::now(),
            final_text: String::new(),
            partial_text: String::new(),
            words: Vec::new(),
            lang: String::new(),
            auto_detected: false,
            saved_record: None,
            recorded_secs: 0.0,
            paused: false,
        }
    }
}

#[derive(Default)]
pub struct TxState {
    pub queue: Vec<QueueItem>,
    pub active: Option<usize>,
    pub control: Option<Arc<JobControl>>,
    pub busy: bool,
    pub paused: bool,
    /// Decoded audio of the active file (kept for playback / re-transcription).
    pub active_audio: Option<Arc<DecodedAudio>>,
}

pub struct AppState {
    pub db: Arc<Db>,
    pub store: Arc<ModelStore>,
    pub engine: Arc<Engine>,
    pub perf: Arc<Monitor>,
    pub settings: Mutex<Settings>,
    pub live: Mutex<LiveState>,
    pub tx: Mutex<TxState>,
    pub editor: Mutex<EditorState>,
    pub notifications: Mutex<VecDeque<(i32, String, String, i32)>>,
    next_notification: AtomicI32,
    pub events: Sender<AppEvent>,
    pub data_dir: PathBuf,
}

impl AppState {
    /// Production constructor. Returns the shared state and the receiver workers report to.
    pub fn new(
        db: Arc<Db>,
        store: Arc<ModelStore>,
        engine: Arc<Engine>,
        perf: Arc<Monitor>,
        settings: Settings,
        data_dir: std::path::PathBuf,
    ) -> (Arc<Self>, std::sync::mpsc::Receiver<AppEvent>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Arc::new(Self {
            db,
            store,
            engine,
            perf,
            settings: Mutex::new(settings),
            live: Mutex::new(Default::default()),
            tx: Mutex::new(Default::default()),
            editor: Mutex::new(Default::default()),
            notifications: Mutex::new(Default::default()),
            next_notification: Default::default(),
            events: tx,
            data_dir,
        });
        (s, rx)
    }

    /// Ephemeral state backed by an in-memory database (tests and design previews).
    pub fn in_memory() -> (Arc<Self>, std::sync::mpsc::Receiver<AppEvent>) {
        let db = Arc::new(crate::database::Db::open(std::path::Path::new(":memory:")).expect("memory db"));
        let store = Arc::new(crate::models::ModelStore::new(std::env::temp_dir().join("vaani-studio-preview-models")));
        let engine = Arc::new(crate::asr::Engine::new(store.clone(), Settings::default()));
        Self::new(db, store, engine, Arc::new(Monitor::new()), Settings::default(), std::env::temp_dir())
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Mutate, persist and apply settings; returns the new value.
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) -> Settings {
        let s = {
            let mut g = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut g);
            g.clone()
        };
        if let Err(e) = s.save(&self.db) {
            tracing::error!(error = %e, "saving settings");
        }
        self.engine.update_settings(&s);
        s
    }

    pub fn notify(&self, text: impl Into<String>, kind: i32) {
        let text = text.into();
        if kind == 2 {
            tracing::error!("{text}");
        } else {
            tracing::info!("{text}");
        }
        if let Ok(mut n) = self.notifications.lock() {
            let id = self.next_notification.fetch_add(1, Ordering::Relaxed);
            n.push_front((id, crate::database::timefmt::now_iso(), text, kind));
            while n.len() > 30 {
                n.pop_back();
            }
        }
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
