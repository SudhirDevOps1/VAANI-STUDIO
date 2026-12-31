//! User preferences, persisted as JSON in the `application_settings` table.

use serde::{Deserialize, Serialize};

pub const SETTINGS_KEY: &str = "settings";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Start with Windows (HKCU Run key). Windows only.
    pub autostart: bool,
    /// When started automatically, begin minimized.
    pub start_minimized: bool,
    /// Closing the window hides it to the system tray instead of quitting.
    pub close_to_tray: bool,
    /// TinyASR low-CPU mode for live sessions.
    pub low_cpu: bool,
    /// Use TinyLID to detect the language automatically.
    pub auto_detect: bool,
    /// Inference threads for TinyASR; 0 = automatic (one per logical core, capped at 4).
    pub threads: usize,
    /// Beam width for file transcription.
    pub beam: usize,
    /// Software input gain multiplier.
    pub input_gain: f32,
    /// Capture buffer size hint in milliseconds.
    pub buffer_ms: u32,
    /// Last used microphone device name.
    pub device_name: Option<String>,
    /// Last used language code.
    pub language: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autostart: false,
            start_minimized: false,
            close_to_tray: false,
            low_cpu: false,
            auto_detect: false,
            threads: 0,
            beam: tinyasr::DEFAULT_BEAM,
            input_gain: 1.0,
            buffer_ms: 200,
            device_name: None,
            language: Some("hi".into()),
        }
    }
}

impl Settings {
    pub fn effective_threads(&self) -> usize {
        if self.threads > 0 {
            self.threads
        } else {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 4)
        }
    }

    pub fn load(db: &crate::database::Db) -> Self {
        match db.get_setting(SETTINGS_KEY) {
            Some(json) => serde_json::from_str(&json).unwrap_or_default(),
            None => Self::default(),
        }
    }

    pub fn save(&self, db: &crate::database::Db) -> crate::database::Result<()> {
        let json = serde_json::to_string(self).expect("settings serialize");
        db.set_setting(SETTINGS_KEY, &json)
    }
}
