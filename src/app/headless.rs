//! Headless rendering for design verification: `vaani-studio --screenshot <file.png> [--page N]`
//! draws the real UI with the software renderer and exits. The data shown in this mode comes from
//! an in-memory database seeded with clearly-labelled sample records; the normal application
//! never uses that path.

use std::{io::Write, rc::Rc, sync::Arc};

use i_slint_renderer_software::MinimalSoftwareWindow;
use slint::{platform::Platform, ComponentHandle, SharedPixelBuffer};

use crate::app::state::AppState;

pub struct HeadlessPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> std::time::Duration {
        std::time::Instant::now().duration_since(*START.get_or_init(std::time::Instant::now))
    }
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Render `page` (0-based navigation index) at `width`×`height` logical pixels and save as PNG.
pub fn screenshot(path: &std::path::Path, page: i32, width: u32, height: u32) -> Result<(), String> {
    let _ = START.set(std::time::Instant::now());
    let window = MinimalSoftwareWindow::new(i_slint_renderer_software::RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(HeadlessPlatform { window: window.clone() })).map_err(|e| format!("platform: {e}"))?;

    let (state, rx) = crate::app::state::AppState::in_memory();
    state.perf.spawn(std::env::temp_dir());
    seed_demo_data(&state);
    let ui = crate::AppWindow::new().map_err(|e| format!("ui: {e}"))?;
    let _controller = crate::app::controller::Controller::new(ui.clone_strong(), state.clone(), rx);
    let st = ui.global::<crate::Store>();
    st.set_current_page(page);
    // Preview-only live state so the dashboard matches the design reference.
    st.set_live_state("recording".into());
    st.set_live_timer("00:00:24".into());
    st.set_live_status("Listening".into());
    st.set_live_final("नमस्कार दोस्तों! यह Vaani Studio है, जो आपको बिल्कुल ऑफ़लाइन, तेज़ और सटीक वॉइस टू टेक्स्ट सुविधा प्रदान करता है और आप अपनी आवाज़ को ".into());
    st.set_live_partial("किसी भी भाषा में आसानी से टेक्स्ट में बदल सकते हैं।".into());
    st.set_live_note("Finalizing transcript...".into());
    st.set_live_level(0.62);
    let bars: Vec<f32> = (0..24).map(|i| 0.25 + 0.7 * ((i as f32 * 0.9).sin().abs())).collect();
    st.set_live_bars(model_rc(bars));

    window.set_size(slint::PhysicalSize::new(width, height));

    // Let layouts, image decoding and timers settle before capturing.
    let mut buffer = SharedPixelBuffer::<slint::Rgb8Pixel>::new(width, height);
    for _ in 0..60 {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(std::time::Duration::from_millis(25));
        window.draw_if_needed(|renderer| {
            renderer.render(buffer.make_mut_slice(), width as usize);
        });
    }
    write_png(path, &buffer).map_err(|e| format!("png: {e}"))
}

/// Minimal PNG encoder (8-bit RGB, no filtering, zlib via flate2).
pub fn write_png(path: &std::path::Path, buf: &SharedPixelBuffer<slint::Rgb8Pixel>) -> std::io::Result<()> {
    let (w, h) = (buf.width(), buf.height());
    let mut raw = Vec::with_capacity((w * h * 3 + h) as usize);
    for y in 0..h {
        raw.push(0); // filter: none
        let row = &buf.as_slice()[(y * w) as usize..((y + 1) * w) as usize];
        for p in row {
            raw.extend_from_slice(&[p.r, p.g, p.b]);
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    let data = z.finish()?;
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    let chunk = |out: &mut std::io::BufWriter<std::fs::File>, kind: &[u8; 4], body: &[u8]| -> std::io::Result<()> {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        out.write_all(&(body.len() as u32).to_be_bytes())?;
        out.write_all(kind)?;
        out.write_all(body)?;
        out.write_all(&crc.sum().to_be_bytes())?;
        Ok(())
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, truecolour
    chunk(&mut out, b"IHDR", &ihdr)?;
    chunk(&mut out, b"IDAT", &data)?;
    chunk(&mut out, b"IEND", &[])?;
    out.flush()
}

/// Sample records for the design preview only.
fn seed_demo_data(state: &Arc<AppState>) {
    let words = |text: &str| -> Vec<crate::database::WordSpan> {
        text.split_whitespace().enumerate().map(|(i, w)| crate::database::WordSpan { text: w.to_string(), start: i as f32 * 0.4, end: i as f32 * 0.4 + 0.35, join: false }).collect()
    };
    let samples = [
        ("meeting_recording.mp3", "hi", 732.0, "नमस्कार दोस्तों! यह Vaani Studio है, जो आपको बिल्कुल ऑफ़लाइन, तेज़ और सटीक वॉइस टू टेक्स्ट सुविधा प्रदान करता है और आप अपनी आवाज़ को किसी भी भाषा में आसानी से टेक्स्ट में बदल सकते हैं।"),
        ("lecture_audio.wav", "en", 480.0, "Welcome to the lecture. Today we will cover the fundamentals of speech recognition and how on-device models process audio in real time."),
        ("song_track.mp3", "pa", 180.0, "ਇੱਕ ਦੋ ਤਿੰਨ ਚਾਰ ਪੰਜ ਛੇ ਸੱਤ ਅੱਠ ਨੌਂ ਦਸ। ਇਹ ਇੱਕ ਉਦਾਹਰਨ ਹੈ।"),
        ("hindi_notes.m4a", "mr", 600.0, "नमस्कार, आज आपण एका नवीन प्रकल्पाबद्दल बोलू. हा प्रकल्प अगदी नवीन आहे."),
    ];
    for (i, (name, lang, secs, text)) in samples.iter().enumerate() {
        let _ = state.db.insert_transcription(&crate::database::NewTranscription {
            name: name.to_string(),
            kind: 1,
            lang: lang.to_string(),
            auto_detected: i == 0,
            words: words(text),
            duration_secs: *secs,
            source_path: None,
            source_size: (*secs * 16000.0 * 2.0) as i64,
            text: None,
        });
    }
    let _ = state.db.insert_transcription(&crate::database::NewTranscription {
        name: "Live session · preview".into(),
        kind: 0,
        lang: "hi".into(),
        auto_detected: true,
        words: words(samples[0].3),
        duration_secs: 24.0,
        source_path: None,
        source_size: 0,
        text: None,
    });
}

fn model_rc(v: Vec<f32>) -> slint::ModelRc<f32> {
    std::rc::Rc::new(slint::VecModel::from(v)).into()
}
