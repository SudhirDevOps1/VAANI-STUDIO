//! Loads and caches TinyASR models. One `Arc<Models>` per installed recognizer pack, shared by
//! every live session or file job that needs it.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use tinyasr::{lid, Models};

use super::AsrError;
use crate::{language, models::{pack, InstallState, PackKind, PACKS}, settings::Settings};

pub struct Engine {
    store: Arc<crate::models::ModelStore>,
    settings: Mutex<Settings>,
    loaded: Mutex<HashMap<String, Arc<Models>>>,
    lid: Mutex<Option<Arc<lid::Model>>>,
    /// Label of the model currently used, shown in the UI ("Hindi · Marathi · Urdu").
    active: Mutex<String>,
}

impl Engine {
    pub fn new(store: Arc<crate::models::ModelStore>, settings: Settings) -> Self {
        Self { store, settings: Mutex::new(settings), loaded: Mutex::new(HashMap::new()), lid: Mutex::new(None), active: Mutex::new("None loaded".into()) }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn update_settings(&self, s: &Settings) {
        let threads_changed = self.settings().effective_threads() != s.effective_threads();
        if let Ok(mut g) = self.settings.lock() {
            *g = s.clone();
        }
        if threads_changed {
            self.unload_all();
        }
    }

    /// Drop every loaded model (after a model is removed, or when thread count changes).
    pub fn unload_all(&self) {
        if let Ok(mut m) = self.loaded.lock() {
            m.clear();
        }
        if let Ok(mut l) = self.lid.lock() {
            *l = None;
        }
        if let Ok(mut a) = self.active.lock() {
            *a = "None loaded".into();
        }
    }

    pub fn active_label(&self) -> String {
        self.active.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn vad_path(&self) -> Result<std::path::PathBuf, AsrError> {
        let vad = PACKS.iter().find(|p| p.kind == PackKind::Vad).expect("vad pack exists");
        match self.store.state_of(vad) {
            InstallState::Installed => Ok(self.store.path_of(vad)),
            _ => Err(AsrError::VadMissing),
        }
    }

    /// The loaded recognizer for a language, loading it from disk on first use.
    pub fn recognizer_for(&self, lang_code: &str) -> Result<(Arc<Models>, &'static language::Language), AsrError> {
        let l = language::by_code(lang_code).ok_or_else(|| AsrError::UnknownLanguage(lang_code.to_string()))?;
        let p = pack(l.pack).expect("language pack exists");
        let models = self.recognizer(p)?;
        Ok((models, l))
    }

    pub fn recognizer(&self, p: &crate::models::Pack) -> Result<Arc<Models>, AsrError> {
        if let Some(m) = self.loaded.lock().ok().and_then(|m| m.get(p.id).cloned()) {
            return Ok(m);
        }
        match self.store.state_of(p) {
            InstallState::Installed => {}
            InstallState::Corrupted => return Err(AsrError::Model(format!("{} is corrupted — remove and download it again", p.name))),
            InstallState::NotInstalled => return Err(AsrError::ModelMissing(language::by_pack(p.id).map(|l| l.name).collect::<Vec<_>>().join(", "))),
        }
        let vad_path = self.vad_path()?;
        let threads = self.settings().effective_threads();
        tracing::info!(pack = p.id, threads, "loading TinyASR model");
        let started = std::time::Instant::now();
        let mut models = Models::load_file(self.store.path_of(p), &vad_path).map_err(|e| AsrError::Model(e.to_string()))?;
        models.set_threads(threads);
        // Optional paragraph model, when the user has installed it.
        if let Some(para) = PACKS.iter().find(|x| x.kind == PackKind::Para) {
            if self.store.state_of(para) == InstallState::Installed {
                if let Err(e) = models.set_para_file(Some(&self.store.path_of(para))) {
                    tracing::warn!(error = e, "tinypar not loaded");
                }
            }
        }
        let models = Arc::new(models);
        if let Ok(mut m) = self.loaded.lock() {
            m.insert(p.id.to_string(), models.clone());
        }
        if let Ok(mut a) = self.active.lock() {
            *a = p.name.to_string();
        }
        tracing::info!(pack = p.id, ms = started.elapsed().as_millis() as u64, "model ready");
        Ok(models)
    }

    /// TinyLID, loaded on demand.
    pub fn lid(&self) -> Result<Arc<lid::Model>, AsrError> {
        if let Some(m) = self.lid.lock().ok().and_then(|l| l.clone()) {
            return Ok(m);
        }
        let p = PACKS.iter().find(|x| x.kind == PackKind::Lid).expect("lid pack exists");
        match self.store.state_of(p) {
            InstallState::Installed => {}
            _ => return Err(AsrError::LidMissing),
        }
        let vad_path = self.vad_path()?;
        let mut model = lid::Model::from_file(self.store.path_of(p)).map_err(|e| AsrError::Model(e.to_string()))?;
        model.set_vad(&std::fs::read(vad_path).map_err(|e| AsrError::Other(e.to_string()))?).map_err(|e| AsrError::Model(e.to_string()))?;
        model.set_threads(self.settings().effective_threads());
        let model = Arc::new(model);
        if let Ok(mut l) = self.lid.lock() {
            *l = Some(model.clone());
        }
        Ok(model)
    }

    pub fn lid_available(&self) -> bool {
        PACKS.iter().find(|x| x.kind == PackKind::Lid).map(|p| self.store.state_of(p) == InstallState::Installed).unwrap_or(false)
    }

    /// Languages the user can currently recognise (installed packs only), in registry order.
    pub fn installed_languages(&self) -> Vec<&'static language::Language> {
        let installed: Vec<&str> = PACKS.iter().filter(|p| p.kind == PackKind::Recognizer && self.store.state_of(p) == InstallState::Installed).map(|p| p.id).collect();
        language::LANGUAGES.iter().filter(|l| installed.contains(&l.pack)).collect()
    }

    /// Run language identification over `audio` (16 kHz mono) restricted to installed languages.
    pub fn detect_language(&self, audio: &[f32]) -> Result<(String, f32), AsrError> {
        let candidates = self.installed_languages();
        if candidates.is_empty() {
            return Err(AsrError::ModelMissing("any language".into()));
        }
        let lid = self.lid()?;
        let codes: Vec<&str> = candidates.iter().map(|l| l.code).collect();
        match lid.detect(audio, &codes) {
            Some((lang, p)) => Ok((lang, p)),
            None => Err(AsrError::LanguageNotDetected),
        }
    }
}
