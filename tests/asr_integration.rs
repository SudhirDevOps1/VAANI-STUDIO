//! End-to-end TinyASR tests with real models and real speech.
//!
//! Set `VAANI_TEST_MODELS=<dir>` to a directory containing the uncompressed model files
//! (`hi-mr-ur.tzf`, `en-ru-uk.tzf`, `silero_vad.onnx`, `tinylid.bin`). Without it these tests are
//! skipped so `cargo test` still works on machines without models.

use std::{path::PathBuf, sync::{mpsc, Arc, atomic::AtomicBool}, time::Instant};

use vaani_studio::{
    app::state::AppState,
    asr::{file::{self, FileEvent, FileTask}, live, Engine},
    audio::decode,
    language,
    models::{self, ModelStore},
    settings::Settings,
};

fn models_dir() -> Option<PathBuf> {
    let dir = std::env::var("VAANI_TEST_MODELS").ok().map(PathBuf::from)?;
    dir.join("silero_vad.onnx").exists().then_some(dir)
}

fn engine(dir: &PathBuf) -> Engine {
    let store = Arc::new(ModelStore::new(dir));
    let mut s = Settings::default();
    s.threads = 2;
    Engine::new(store, s)
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

#[test]
fn catalog_languages_exist_in_model_files() {
    let Some(dir) = models_dir() else { return };
    let engine = engine(&dir);
    for code in ["hi", "mr", "ur", "en"] {
        let (m, _) = engine.recognizer_for(code).unwrap_or_else(|e| panic!("{code}: {e}"));
        assert!(m.langs().iter().any(|l| *l == code), "{code} not in {:?}", m.langs());
    }
    // Languages the pack contains but the product does not advertise are still in the file.
    let ru_pack = engine.recognizer(models::pack("en-ru-uk").unwrap()).unwrap();
    assert!(ru_pack.langs().iter().any(|l| *l == "ru"));
    println!("hi-mr-ur langs: {:?}  en-ru-uk langs: {:?}", engine.recognizer_for("hi").unwrap().0.langs(), ru_pack.langs());
    assert!(engine.recognizer_for("ta").is_err(), "ta pack is not installed in the test dir");
}

#[test]
fn decodes_fixtures_to_16k_mono() {
    for f in ["en.wav"] {
        let a = decode::decode_file(&fixture(f), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(a.sample_rate, 16_000);
        assert_eq!(a.channels, 1);
        assert!((a.duration_secs - 11.8).abs() < 0.3, "{}: {} s", f, a.duration_secs);
        assert!((a.peaks.len() as f64 - a.duration_secs * 4.0).abs() <= 1.0);
        assert!(!a.waveform(64).iter().all(|p| *p == 0.0));
        assert!(a.peaks.iter().all(|p| (0.0..=1.0).contains(p)));
    }
    assert!(decode::decode_file(&fixture("missing.wav"), &AtomicBool::new(false), |_| {}).is_err());
}

#[test]
fn detects_language_with_tinylid() {
    let Some(dir) = models_dir() else { return };
    let engine = engine(&dir);
    let en = decode::decode_file(&fixture("en.wav"), &AtomicBool::new(false), |_| {}).unwrap();
    let (l, p) = engine.detect_language(&en.samples).expect("english detected");
    println!("english clip -> {l} ({p:.2})");
    assert_eq!(l, "en");
    assert!(p > 0.5, "confidence {p}");
    // Pure silence carries no language: the detector must say so rather than guess.
    assert!(engine.detect_language(&vec![0.0; 16_000 * 3]).is_err());
}

fn transcribe(path: &std::path::Path, lang: &str, engine: &Arc<Engine>) -> (String, f64, f64) {
    let state = AppState::in_memory().0;
    let (tx, rx) = mpsc::channel::<FileEvent>();
    let control = file::JobControl::new();
    let started = Instant::now();
    std::thread::scope(|s| {
        s.spawn(|| file::run_queue(engine.clone(), state.db.clone(), vec![FileTask { path: path.to_path_buf(), language: Some(lang.into()), auto_detect: false }], control, tx));
        loop {
            match rx.recv().unwrap() {
                FileEvent::Done { text, .. } => return (text, started.elapsed().as_secs_f64(), 0.0),
                FileEvent::Failed { message, .. } => panic!("failed: {message}"),
                _ => {}
            }
        }
    })
}

#[test]
fn transcribes_english_speech() {
    let Some(dir) = models_dir() else { return };
    let engine = Arc::new(engine(&dir));
    let rss_before = vaani_studio::performance::resident_bytes().unwrap_or(0);
    let (text, wall, _) = transcribe(&fixture("en.wav"), "en", &engine);
    let rss_after = vaani_studio::performance::resident_bytes().unwrap_or(0);
    println!("EN ({wall:.2}s): {text}");
    for w in ["recognition", "computer", "internet", "connection"] {
        assert!(text.to_lowercase().contains(w), "missing {w:?} in {text:?}");
    }
    let rtf = 11.86 / wall;
    println!("RTF {rtf:.1}x  RSS {rss_before} -> {rss_after} bytes");
    // Debug builds are ~100x slower than release; only release builds must beat real time.
    #[cfg(not(debug_assertions))]
    assert!(rtf > 1.0, "slower than real time: {rtf}");
    let _ = (rss_before, rss_after);
}

#[test]
fn hindi_pack_recognises_without_crashing() {
    // No Hindi speech sample was available in the build environment (see tests/README.md), so this
    // only proves the hi-mr-ur model decodes audio end-to-end and yields timed words or nothing —
    // never a panic or a substitute engine.
    let Some(dir) = models_dir() else { return };
    let engine = Arc::new(engine(&dir));
    let (text, wall, _) = transcribe(&fixture("en.wav"), "hi", &engine);
    println!("HI pack on English clip ({wall:.2}s): {text:?}");
}

#[test]
fn live_session_streams_and_finishes() {
    let Some(dir) = models_dir() else { return };
    let engine = Arc::new(engine(&dir));
    let audio = decode::decode_file(&fixture("en.wav"), &AtomicBool::new(false), |_| {}).unwrap();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let eng = engine.clone();
    let worker = std::thread::spawn(move || live::run(eng, live::LiveOptions { language: Some("en".into()), low_cpu: false }, cmd_rx, ev_tx));
    let mut partials = 0;
    let mut final_text = String::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            for block in audio.samples.chunks(16_000) {
                let _ = cmd_tx.send(live::LiveCommand::Audio(block.to_vec()));
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            let _ = cmd_tx.send(live::LiveCommand::Stop);
        });
        for e in ev_rx {
            match e {
                live::LiveEvent::Partial(t) if !t.is_empty() => partials += 1,
                live::LiveEvent::Finished { text, words, .. } => {
                    final_text = text;
                    assert!(!words.is_empty());
                }
                live::LiveEvent::Error(m) => panic!("{m}"),
                _ => {}
            }
        }
    });
    worker.join().unwrap();
    println!("LIVE partials={partials} final={final_text:?}");
    // Debug builds are too slow to re-decode the open sentence while audio streams in.
    #[cfg(not(debug_assertions))]
    assert!(partials > 0, "no partial results streamed");
    assert!(final_text.to_lowercase().contains("recognition"), "{final_text:?}");
}

#[test]
fn missing_model_is_reported_not_substituted() {
    let dir = std::env::temp_dir().join("vaani-empty-models-test");
    let _ = std::fs::create_dir_all(&dir);
    let engine = engine(&dir);
    let err = match engine.recognizer_for("hi") {
        Ok(_) => panic!("model unexpectedly available"),
        Err(e) => e,
    };
    assert!(matches!(err, vaani_studio::asr::AsrError::ModelMissing(_)), "{err}");
    assert!(language::by_code("bhojpuri").is_none(), "Bhojpuri must not be advertised");
    assert!(models::pack("hi-mr-ur").is_some());
}
