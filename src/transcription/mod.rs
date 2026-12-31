//! Transcription job queue shared by the Audio Transcription studio and the file worker.

use std::{path::PathBuf, sync::Arc};

use crate::audio::decode::DecodedAudio;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueStatus {
    Queued,
    Decoding,
    Transcribing,
    Done,
    Error,
    Cancelled,
}

impl QueueStatus {
    pub fn label(self) -> &'static str {
        match self {
            QueueStatus::Queued => "queued",
            QueueStatus::Decoding => "decoding",
            QueueStatus::Transcribing => "transcribing",
            QueueStatus::Done => "done",
            QueueStatus::Error => "error",
            QueueStatus::Cancelled => "cancelled",
        }
    }

    /// Whether "Transcribe All" picks this item up again.
    pub fn is_retryable(self) -> bool {
        matches!(self, QueueStatus::Queued | QueueStatus::Error | QueueStatus::Cancelled)
    }
}

#[derive(Clone)]
pub struct QueueItem {
    pub path: PathBuf,
    pub status: QueueStatus,
    pub progress: f32,
    pub duration: f64,
    pub error: String,
    pub audio: Option<Arc<DecodedAudio>>,
    pub record_id: Option<i64>,
    pub lang: Option<String>,
}

impl QueueItem {
    pub fn new(path: PathBuf) -> Self {
        Self { path, status: QueueStatus::Queued, progress: 0.0, duration: 0.0, error: String::new(), audio: None, record_id: None, lang: None }
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.path.to_string_lossy().to_string())
    }

    pub fn reset(&mut self) {
        self.status = QueueStatus::Queued;
        self.error.clear();
        self.progress = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_returns_to_queued() {
        let mut q = QueueItem::new(PathBuf::from("a.wav"));
        q.status = QueueStatus::Error;
        q.error = "x".into();
        assert!(q.is_retryable_status());
        q.reset();
        assert_eq!(q.status, QueueStatus::Queued);
        assert!(q.error.is_empty());
        assert!(!QueueStatus::Done.is_retryable());
    }

    impl QueueItem {
        fn is_retryable_status(&self) -> bool {
            self.status.is_retryable()
        }
    }
}
