//! Vaani Studio — premium offline speech recognition for Windows, powered by TinyASR.

#![forbid(unsafe_op_in_unsafe_fn)]

use std::{path::PathBuf, sync::Arc};

use slint::ComponentHandle;
use vaani_studio::{app, asr, audio::TARGET_RATE, database, models, performance, settings, AppWindow};
use vaani_studio::app::state::AppState;

fn data_dir() -> PathBuf {
    directories::ProjectDirs::from("com", "Vaani", "Vaani Studio")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn init_tracing(dir: &PathBuf) {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_dir = dir.join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let writer = tracing_appender::non_blocking(tracing_appender::rolling::daily(log_dir, "vaani-studio.log"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer.0)
        .with_ansi(false)
        .try_init();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), sample_rate = TARGET_RATE, "Vaani Studio starting");
}

fn main() {
    // Design-verification mode: render the UI headlessly to a PNG and exit.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--screenshot") {
        let path = args.get(i + 1).cloned().unwrap_or_else(|| "vaani-preview.png".into());
        let page: i32 = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0);
        match app::headless::screenshot(std::path::Path::new(&path), page, 1440, 900) {
            Ok(()) => println!("wrote {path}"),
            Err(e) => {
                eprintln!("screenshot failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let dir = data_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("Cannot create data directory {}: {e}", dir.display());
        std::process::exit(2);
    }
    init_tracing(&dir);

    let db = match database::Db::open(&dir.join("vaani-studio.db")) {
        Ok(db) => Arc::new(db),
        Err(e) => {
            eprintln!("Cannot open database: {e}");
            std::process::exit(2);
        }
    };
    let store = Arc::new(models::ModelStore::new(dir.join("models")));
    let settings = settings::Settings::load(&db);
    let engine = Arc::new(asr::Engine::new(store.clone(), settings.clone()));
    let perf = Arc::new(performance::Monitor::new());
    perf.spawn(dir.clone());

    let (state, rx) = AppState::new(db, store, engine, perf, settings, dir);

    let ui = match AppWindow::new() {
        Ok(ui) => ui,
        Err(e) => {
            tracing::error!(error = %e, "could not create the window");
            eprintln!("Could not create the window: {e}");
            std::process::exit(2);
        }
    };
    let controller = app::controller::Controller::new(ui.clone_strong(), state, rx);

    // Explorer drag & drop on Windows: dropped files go to the transcription queue.
    #[cfg(windows)]
    {
        if let Some(hwnd) = hwnd_of(&ui) {
            let result = vaani_studio::windows::install_drop_target(
                hwnd,
                Box::new(move |paths| {
                    let _ = slint::invoke_from_event_loop(move || {
                        DROP_PATHS.with(|slot| slot.borrow_mut().extend(paths));
                        DROP_SIGNAL.with(|s| s.set(true));
                    });
                }),
            );
            if let Err(e) = result {
                tracing::warn!(error = %e, "drag & drop not available");
            }
        }
    }

    ui.show().expect("could not show the window");
    if std::env::args().any(|a| a == "--minimized") {
        ui.window().set_minimized(true);
    }
    tracing::info!("window shown; entering event loop");
    let result = ui.run();
    drop(controller);
    if let Err(e) = result {
        tracing::error!(error = %e, "event loop ended with an error");
    }
    tracing::info!("Vaani Studio exited cleanly");
}

/// Native window handle (Windows only).
#[cfg(windows)]
fn hwnd_of(ui: &AppWindow) -> Option<isize> {
    use raw_window_handle::HasWindowHandle;
    let window_handle = ui.window().window_handle();
    let handle = window_handle.window_handle().ok()?;
    match handle.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

thread_local! {
    /// Files dropped from Explorer between two UI ticks.
    static DROP_PATHS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    static DROP_SIGNAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(windows))]
#[allow(dead_code)]
fn drain_dropped() -> Vec<PathBuf> { Vec::new() }

#[cfg(windows)]
fn drain_dropped() -> Vec<PathBuf> {
    if !DROP_SIGNAL.with(|s| s.replace(false)) {
        return Vec::new();
    }
    DROP_PATHS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}
