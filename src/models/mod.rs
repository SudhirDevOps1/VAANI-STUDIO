//! Pinned TinyASR model catalog and the installer (download → SHA-256 verify → decompress → load check).
//!
//! Models are never bundled and never downloaded without an explicit user action. Every entry pins
//! the upstream commit and the SHA-256 of the compressed file, so a tampered or truncated download
//! is rejected before it is ever loaded.

use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use sha2::{Digest, Sha256};
use tinyasr::{lid, Models};

/// Upstream commit the model files and hashes are pinned to.
pub const TINYASR_COMMIT: &str = "c2e03f26442ab2e4b9e14c3919a85eede2f86d84";
const URL_BASE: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr";

/// One downloadable model file.
#[derive(Debug, Clone, Copy)]
pub struct Pack {
    pub id: &'static str,
    /// Human readable name.
    pub name: &'static str,
    /// File name inside the upstream `models/` directory (gzip compressed).
    pub remote: &'static str,
    /// Installed file name (uncompressed).
    pub local: &'static str,
    pub sha256_gz: &'static str,
    /// Uncompressed size in bytes (for storage display before installation).
    pub size_bytes: u64,
    /// Whether the app cannot recognise speech without this file.
    pub required: bool,
    pub kind: PackKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackKind {
    /// Zipformer recognizer covering several languages (`pack` ids referenced by `crate::language`).
    Recognizer,
    /// Silero VAD — required by every recognizer.
    Vad,
    /// TinyLID language identifier — required for automatic language detection.
    Lid,
    /// Optional paragraph formatting model.
    Para,
}

pub const PACKS: &[Pack] = &[
    Pack {
        id: "hi-mr-ur",
        name: "Hindi · Marathi · Urdu",
        remote: "hi-mr-ur.tzf.gz",
        local: "hi-mr-ur.tzf",
        sha256_gz: "5f537351717b1770462a9d5b5c073e02a8f861b7610afcf517f7b7127cff3840",
        size_bytes: 42_916_681,
        required: false,
        kind: PackKind::Recognizer,
    },
    Pack {
        id: "gu-bn-pa-si-or-as",
        name: "Gujarati · Bengali · Punjabi (+ Sinhala, Odia, Assamese)",
        remote: "gu-bn-pa-si-or-as.tzf.gz",
        local: "gu-bn-pa-si-or-as.tzf",
        sha256_gz: "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d",
        size_bytes: 51_200_000,
        required: false,
        kind: PackKind::Recognizer,
    },
    Pack {
        id: "ta-te-kn-ml",
        name: "Tamil · Telugu · Kannada · Malayalam",
        remote: "ta-te-kn-ml.tzf.gz",
        local: "ta-te-kn-ml.tzf",
        sha256_gz: "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        size_bytes: 51_800_000,
        required: false,
        kind: PackKind::Recognizer,
    },
    Pack {
        id: "en-ru-uk",
        name: "English (+ Russian, Ukrainian)",
        remote: "en-ru-uk.tzf.gz",
        local: "en-ru-uk.tzf",
        sha256_gz: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        size_bytes: 38_257_705,
        required: false,
        kind: PackKind::Recognizer,
    },
    Pack {
        id: "silero-vad",
        name: "Speech activity detector (required)",
        remote: "silero_vad.onnx.gz",
        local: "silero_vad.onnx",
        sha256_gz: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
        size_bytes: 2_204_103,
        required: true,
        kind: PackKind::Vad,
    },
    Pack {
        id: "tinylid",
        name: "Language identifier (for auto-detect)",
        remote: "tinylid.bin.gz",
        local: "tinylid.bin",
        sha256_gz: "3c5a84e8ef21c8245f07a9fe1f3ea2c0bf1366b2a2db7ecc26668d491ecf8e79",
        size_bytes: 4_443_098,
        required: false,
        kind: PackKind::Lid,
    },
    Pack {
        id: "tinypar",
        name: "Paragraph formatting (optional)",
        remote: "tinypar.tpar.gz",
        local: "tinypar.tpar",
        sha256_gz: "e8b35212b43fd673de7fd86ced813fe44a2b126132a52b1c394d227e04917f4c",
        size_bytes: 750_000,
        required: false,
        kind: PackKind::Para,
    },
];

pub fn pack(id: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.id == id)
}

pub fn url_for(p: &Pack) -> String {
    format!("{URL_BASE}/{TINYASR_COMMIT}/models/{}", p.remote)
}

/// Installation state of a pack as reported to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    NotInstalled,
    Installed,
    Corrupted,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("network error: {0}")]
    Network(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("model file is corrupted: {0}")]
    Corrupted(String),
    #[error("download cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Progress of an in-flight download, shared with the UI.
#[derive(Debug, Default)]
pub struct DownloadProgress {
    pub received: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

impl DownloadProgress {
    pub fn fraction(&self) -> f32 {
        let t = self.total.load(Ordering::Relaxed);
        if t == 0 {
            0.0
        } else {
            (self.received.load(Ordering::Relaxed) as f64 / t as f64).clamp(0.0, 1.0) as f32
        }
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Manages the on-disk model directory.
pub struct ModelStore {
    dir: PathBuf,
    active: Mutex<Vec<(String, Arc<DownloadProgress>)>>,
    /// Load-verification results keyed by (file, modification time) so the expensive TinyASR parse
    /// runs once per file version, not on every UI refresh.
    verified: Mutex<std::collections::HashMap<(PathBuf, std::time::SystemTime), bool>>,
}

impl ModelStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), active: Mutex::new(Vec::new()), verified: Mutex::new(std::collections::HashMap::new()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_of(&self, p: &Pack) -> PathBuf {
        self.dir.join(p.local)
    }

    pub fn progress_of(&self, id: &str) -> Option<Arc<DownloadProgress>> {
        self.active.lock().ok()?.iter().find(|(i, _)| i == id).map(|(_, p)| p.clone())
    }

    pub fn is_downloading(&self, id: &str) -> bool {
        self.progress_of(id).is_some()
    }

    /// Current install state from disk. Loading a model to validate it is expensive, so the result
    /// is cached per file modification time.
    pub fn state_of(&self, p: &Pack) -> InstallState {
        let path = self.path_of(p);
        let Ok(meta) = fs::metadata(&path) else {
            return InstallState::NotInstalled;
        };
        if !meta.is_file() {
            return InstallState::NotInstalled;
        }
        let key = (path.clone(), meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH));
        if let Ok(cache) = self.verified.lock() {
            if let Some(ok) = cache.get(&key) {
                return if *ok { InstallState::Installed } else { InstallState::Corrupted };
            }
        }
        let ok = verify_load(p, &path);
        if let Ok(mut cache) = self.verified.lock() {
            cache.retain(|(k, _), _| k != &path);
            cache.insert(key, ok);
        }
        if ok {
            InstallState::Installed
        } else {
            InstallState::Corrupted
        }
    }

    /// Bytes used by installed model files.
    pub fn storage_used(&self) -> u64 {
        PACKS
            .iter()
            .filter_map(|p| fs::metadata(self.path_of(p)).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }

    /// Download a pack in the calling thread (run it on a worker). Returns when the file is
    /// installed and verified. `None` is returned for a pack that is already installed.
    pub fn install(&self, p: &Pack) -> Result<(), ModelError> {
        if let Some(active) = self.progress_of(p.id) {
            if !active.is_cancelled() {
                return Err(ModelError::Other("already downloading".into()));
            }
        }
        let progress = Arc::new(DownloadProgress::default());
        {
            let mut active = self.active.lock().map_err(|_| ModelError::Other("lock".into()))?;
            active.retain(|(id, _)| id != p.id);
            active.push((p.id.to_string(), progress.clone()));
        }
        let result = self.install_inner(p, &progress);
        if let Ok(mut active) = self.active.lock() {
            active.retain(|(id, _)| id != p.id);
        }
        result
    }

    fn install_inner(&self, p: &Pack, progress: &DownloadProgress) -> Result<(), ModelError> {
        fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!("{}.part", p.local));
        let gz_path = self.dir.join(format!("{}.gz", p.local));
        let final_path = self.path_of(p);

        // Download the gzip stream to a temp file, hashing as we go.
        // rustls with the pure-Rust `ring` provider: no cmake/NASM needed to build the app.
        #[allow(deprecated)] // ring has no post-quantum algorithms; fine for fetching public model files
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent = ureq::Agent::config_builder().tls_config(tls).timeout_global(Some(std::time::Duration::from_secs(3600))).build().new_agent();
        let resp = agent
            .get(&url_for(p))
            .call()
            .map_err(|e| ModelError::Network(e.to_string()))?;
        let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        progress.total.store(total, Ordering::Relaxed);
        let mut body = resp.into_body();
        let mut reader = body.as_reader();
        let mut hasher = Sha256::new();
        let mut file = BufWriter::new(File::create(&part)?);
        let mut buf = vec![0u8; 64 * 1024];
        let mut received: u64 = 0;
        loop {
            if progress.is_cancelled() {
                let _ = file.flush();
                let _ = fs::remove_file(&part);
                return Err(ModelError::Cancelled);
            }
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            received += n as u64;
            progress.received.store(received, Ordering::Relaxed);
        }
        file.flush()?;
        let actual = hex::encode(hasher.finalize());
        if actual != p.sha256_gz {
            let _ = fs::remove_file(&part);
            return Err(ModelError::Checksum { expected: p.sha256_gz.to_string(), actual });
        }
        fs::rename(&part, &gz_path)?;

        // Decompress to the final file.
        let mut decoder = flate2::read::GzDecoder::new(BufReader::new(File::open(&gz_path)?));
        let tmp = self.dir.join(format!("{}.tmp", p.local));
        let mut out = BufWriter::new(File::create(&tmp)?);
        std::io::copy(&mut decoder, &mut out)?;
        out.flush()?;
        if !verify_load(p, &tmp) {
            let _ = fs::remove_file(&tmp);
            let _ = fs::remove_file(&gz_path);
            return Err(ModelError::Corrupted(p.local.to_string()));
        }
        fs::rename(&tmp, &final_path)?;
        let _ = fs::remove_file(&gz_path); // keep only the uncompressed model on disk
        Ok(())
    }

    pub fn remove(&self, p: &Pack) -> Result<(), ModelError> {
        if self.is_downloading(p.id) {
            return Err(ModelError::Other("download in progress".into()));
        }
        for f in [self.path_of(p), self.dir.join(format!("{}.gz", p.local)), self.dir.join(format!("{}.part", p.local)), self.dir.join(format!("{}.tmp", p.local))] {
            if f.exists() {
                fs::remove_file(f)?;
            }
        }
        Ok(())
    }

    /// Full verification: file loads with TinyASR. Returns the failure reason if not.
    pub fn verify(&self, p: &Pack) -> Result<(), ModelError> {
        let path = self.path_of(p);
        if !path.exists() {
            return Err(ModelError::Other("not installed".into()));
        }
        if verify_load(p, &path) {
            Ok(())
        } else {
            Err(ModelError::Corrupted(p.local.to_string()))
        }
    }
}

/// Try to parse the model file with TinyASR. Any error means the file is unusable.
fn verify_load(p: &Pack, path: &Path) -> bool {
    match p.kind {
        PackKind::Recognizer => {
            let vad = PACKS.iter().find(|x| x.kind == PackKind::Vad).expect("vad pack");
            let vad_path = path.with_file_name(vad.local);
            match Models::load_file(path, &vad_path) {
                Ok(m) => !m.langs().is_empty(),
                Err(_) => false,
            }
        }
        PackKind::Vad => {
            let bytes = match fs::read(path) {
                Ok(b) => b,
                Err(_) => return false,
            };
            tinyasr::Vad::from_onnx(&bytes).is_ok()
        }
        PackKind::Lid => lid::Model::from_file(path).is_ok(),
        PackKind::Para => fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false),
    }
}

pub fn sha256_file(path: &Path) -> Result<String, ModelError> {
    let mut h = Sha256::new();
    let mut f = BufReader::new(File::open(path)?);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}
