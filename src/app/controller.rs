//! Wires the Slint UI to the application state and the worker threads.
//!
//! Everything in this file runs on the UI thread. Workers report through `AppEvent`; a 50 ms timer
//! drains that queue and animates meters, a 1 s timer refreshes system statistics.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        mpsc::{sync_channel, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::{HistoryItem, LangInfo, LanguageChip, ModelItem, Notification, Store, TxFile};

use crate::{
    app::state::{lock, AppEvent, AppState, LivePhase},
    transcription::{QueueItem, QueueStatus},
    asr::{file, live, FileTask},
    audio::{capture, decode, playback::Playback},
    database::{NewTranscription, TranscriptionRecord},
    export,
    models::{self, InstallState, PackKind, PACKS},
    performance,
};

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(v)).into()
}

fn ss(s: impl AsRef<str>) -> SharedString {
    SharedString::from(s.as_ref())
}

fn history_item(r: &TranscriptionRecord) -> HistoryItem {
    HistoryItem {
        id: r.id as i32,
        name: ss(&r.name),
        date: ss(crate::database::timefmt::display(&r.created_at)),
        duration: ss(if r.kind == 1 { crate::audio::format_duration_short(r.duration_secs) } else { crate::audio::format_clock(r.duration_secs) }),
        lang: ss(crate::language::display_name(&r.lang)),
        kind: r.kind,
        words: r.word_count,
        ..Default::default()
    }
}

fn format_duration_long(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        format!("{s} sec")
    } else if s < 3600 {
        format!("{} min", (s + 59) / 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// UI-thread-only handles that must not cross threads (audio streams, playback).
#[derive(Default)]
struct UiHandles {
    live_capture: Option<capture::Capture>,
    test_capture: Option<capture::Capture>,
    playback: Option<Playback>,
    pending_seek: f64,
}

pub struct Controller {
    ui: crate::AppWindow,
    tray: Option<crate::TrayIcon>,
    state: Arc<AppState>,
    rx: Receiver<AppEvent>,
    handles: RefCell<UiHandles>,
    last_bars: RefCell<Vec<f32>>,
    poll_timer: Timer,
    perf_timer: Timer,
    quitting: bool,
}

impl Controller {
    pub fn new(ui: crate::AppWindow, state: Arc<AppState>, rx: Receiver<AppEvent>) -> Rc<Self> {
        let tray = crate::TrayIcon::new().ok();
        if tray.is_none() {
            tracing::warn!("system tray unavailable");
        }
        let c = Rc::new(Self { ui: ui.clone_strong(), tray, state, rx, handles: RefCell::new(UiHandles::default()), last_bars: RefCell::new(Vec::new()), poll_timer: Timer::default(), perf_timer: Timer::default(), quitting: false });
        c.wire();
        c.start_timers();
        c.refresh_all();
        c
    }

    fn s(&self) -> Store<'_> {
        self.ui.global::<Store>()
    }

    // ------------------------------------------------------------------ wiring
    fn wire(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        {
            let w = w.clone();
            self.s().on_nav(move |page| {
                if let Some(c) = w.upgrade() {
                    c.nav(page);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_start(move || {
                if let Some(c) = w.upgrade() {
                    c.live_start();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_pause_resume(move || {
                if let Some(c) = w.upgrade() {
                    c.live_pause_resume();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_stop(move || {
                if let Some(c) = w.upgrade() {
                    c.live_stop();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_clear(move || {
                if let Some(c) = w.upgrade() {
                    c.live_clear();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_copy(move || {
                if let Some(c) = w.upgrade() {
                    c.live_copy();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_save(move || {
                if let Some(c) = w.upgrade() {
                    c.live_save();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_select_device(move |i| {
                if let Some(c) = w.upgrade() {
                    c.live_select_device(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_select_lang(move |i| {
                if let Some(c) = w.upgrade() {
                    c.live_select_lang(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_live_toggle_auto(move |v| {
                if let Some(c) = w.upgrade() {
                    c.live_toggle_auto(v);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_browse(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_browse();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_files_dropped(move |path| {
                if let Some(c) = w.upgrade() {
                    c.files_dropped(path);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_remove(move |i| {
                if let Some(c) = w.upgrade() {
                    c.tx_remove(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_clear(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_clear();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_transcribe(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_transcribe();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_cancel(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_cancel();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_pause_resume(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_pause_resume();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_select(move |i| {
                if let Some(c) = w.upgrade() {
                    c.tx_select(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_export(move |_hint| {
                if let Some(c) = w.upgrade() {
                    c.tx_export(_hint);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_play(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_play();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_seek(move |f| {
                if let Some(c) = w.upgrade() {
                    c.tx_seek(f);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_open_editor(move || {
                if let Some(c) = w.upgrade() {
                    c.tx_open_editor();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_select_lang(move |i| {
                if let Some(c) = w.upgrade() {
                    c.tx_select_lang(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_tx_toggle_auto(move |v| {
                if let Some(c) = w.upgrade() {
                    c.tx_toggle_auto(v);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_text_changed(move |t| {
                if let Some(c) = w.upgrade() {
                    c.ed_text_changed(t);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_copy_all(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_copy_all();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_copy_selection(move |a, b| {
                if let Some(c) = w.upgrade() {
                    c.ed_copy_selection(a, b);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_save(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_save();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_export(move |_hint| {
                if let Some(c) = w.upgrade() {
                    c.ed_export(_hint);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_undo(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_undo();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_redo(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_redo();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_search_next(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_search_next();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_replace_one(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_replace_one();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_replace_all(move || {
                if let Some(c) = w.upgrade() {
                    c.ed_replace_all();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_ed_select_segment(move |i| {
                if let Some(c) = w.upgrade() {
                    c.ed_select_segment(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_hist_search(move |_q| {
                if let Some(c) = w.upgrade() {
                    c.hist_search(_q);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_hist_open(move |id| {
                if let Some(c) = w.upgrade() {
                    c.hist_open(id);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_hist_export(move |id, _hint| {
                if let Some(c) = w.upgrade() {
                    c.hist_export(id, _hint);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_hist_delete(move |id| {
                if let Some(c) = w.upgrade() {
                    c.hist_delete(id);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_mdl_download(move |i| {
                if let Some(c) = w.upgrade() {
                    c.mdl_download(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_mdl_cancel(move |i| {
                if let Some(c) = w.upgrade() {
                    c.mdl_cancel(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_mdl_remove(move |i| {
                if let Some(c) = w.upgrade() {
                    c.mdl_remove(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_mdl_verify(move |i| {
                if let Some(c) = w.upgrade() {
                    c.mdl_verify(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_mdl_open_dir(move || {
                if let Some(c) = w.upgrade() {
                    c.mdl_open_dir();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_lang_toggle(move |i| {
                if let Some(c) = w.upgrade() {
                    c.lang_toggle(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_as_select_device(move |i| {
                if let Some(c) = w.upgrade() {
                    c.as_select_device(i);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_as_refresh(move || {
                if let Some(c) = w.upgrade() {
                    c.as_refresh();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_as_test_level(move |start| {
                if let Some(c) = w.upgrade() {
                    c.as_test_level(start);
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_perf_reset(move || {
                if let Some(c) = w.upgrade() {
                    c.perf_reset();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_set_change(move || {
                if let Some(c) = w.upgrade() {
                    c.set_change();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_db_backup(move || {
                if let Some(c) = w.upgrade() {
                    c.db_backup();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_db_restore(move || {
                if let Some(c) = w.upgrade() {
                    c.db_restore();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_db_delete_all(move || {
                if let Some(c) = w.upgrade() {
                    c.db_delete_all();
                }
            });
        }
        {
            let w = w.clone();
            self.s().on_open_url(move |url| {
                if let Some(c) = w.upgrade() {
                    c.open_url(url);
                }
            });
        }
        if let Some(tray) = &self.tray {
            let w1 = w.clone();
            tray.global::<Store>().on_tray_show(move || {
                if let Some(c) = w1.upgrade() {
                    c.show_window();
                }
            });
            let w2 = w.clone();
            tray.global::<Store>().on_tray_toggle_live(move || {
                if let Some(c) = w2.upgrade() {
                    if lock(&c.state.live).phase == LivePhase::Running {
                        c.live_stop();
                    } else {
                        c.show_window();
                        c.live_start();
                    }
                }
            });
            let w3 = w.clone();
            tray.global::<Store>().on_quit(move || {
                if let Some(c) = w3.upgrade() {
                    c.quit();
                }
            });
        }
        // Window close: hide to tray when enabled, otherwise quit.
        let w = Rc::downgrade(self);
        self.ui.window().on_close_requested(move || {
            let Some(c) = w.upgrade() else { return slint::CloseRequestResponse::HideWindow };
            if c.s().get_cfg_close_to_tray() && !c.quitting {
                let _ = c.ui.hide();
                slint::CloseRequestResponse::HideWindow
            } else {
                c.shutdown();
                slint::CloseRequestResponse::HideWindow
            }
        });
    }

    fn start_timers(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.poll_timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
            if let Some(c) = w.upgrade() {
                c.poll();
            }
        });
        let w = Rc::downgrade(self);
        self.perf_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            if let Some(c) = w.upgrade() {
                c.tick_perf();
                c.refresh_models();
            }
        });
    }

    pub fn show_window(&self) {
        let _ = self.ui.show();
        self.ui.window().set_minimized(false);
    }

    fn quit(&self) {
        self.shutdown();
        let _ = slint::quit_event_loop();
    }

    /// Graceful shutdown: stop capture, stop workers, flush the database.
    fn shutdown(&self) {
        if lock(&self.state.live).phase == LivePhase::Running {
            self.stop_capture_only();
            if let Some(c) = lock(&self.state.live).cmd.take() {
                let _ = c.send(live::LiveCommand::Stop);
            }
        }
        if let Some(ctl) = lock(&self.state.tx).control.take() {
            ctl.cancel();
        }
        self.handles.borrow_mut().live_capture = None;
        self.handles.borrow_mut().playback = None;
        self.handles.borrow_mut().test_capture = None;
        tracing::info!("shutdown: audio stopped, database connection will close on exit");
    }

    fn refresh_all(&self) {
        self.refresh_languages();
        self.refresh_devices();
        self.refresh_dashboard();
        self.refresh_models();
        self.refresh_history();
        self.refresh_settings();
        self.push_notifications();
        let s = self.s();
        s.set_app_version(env!("CARGO_PKG_VERSION").into());
        s.set_mdl_dir(ss(self.state.store.dir().to_string_lossy().to_string()));
        self.tick_perf();
    }

    // ------------------------------------------------------------------ polling
    fn poll(&self) {
        loop {
            match self.rx.try_recv() {
                Ok(ev) => self.handle_event(ev),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        self.tick_meters();
    }

    fn handle_event(&self, ev: AppEvent) {
        match ev {
            AppEvent::Live(e) => self.on_live_event(e),
            AppEvent::LiveCaptureError(msg) => {
                self.state.notify(format!("Microphone error: {msg}"), 2);
                self.stop_live(false);
            }
            AppEvent::File(e) => self.on_file_event(e),
            AppEvent::Download { id, result } => {
                match &result {
                    Ok(()) => {
                        let p = models::pack(&id).expect("pack");
                        let langs = crate::language::by_pack(p.id).map(|l| l.name).collect::<Vec<_>>().join(", ");
                        let _ = self.state.db.record_model_installed(p.id, p.name, &langs, p.size_bytes as i64, models::TINYASR_COMMIT);
                        self.state.notify(format!("Installed {}", p.name), 1);
                        self.state.engine.unload_all();
                        self.refresh_languages();
                    }
                    Err(models::ModelError::Cancelled) => {}
                    Err(e) => self.state.notify(format!("Download failed: {e}"), 2),
                }
                self.refresh_models();
            }
            AppEvent::Verified { id, result } => {
                let p = models::pack(&id).expect("pack");
                match result {
                    Ok(()) => self.state.notify(format!("{} verified", p.name), 1),
                    Err(e) => self.state.notify(format!("{} failed verification: {e}", p.name), 2),
                }
            }
        }
        self.push_notifications();
    }

    fn push_notifications(&self) {
        let list = lock(&self.state.notifications).iter().map(|(id, time, text, kind)| Notification { id: *id, time: ss(crate::database::timefmt::display(time)), text: ss(text), kind: *kind, ..Default::default() }).collect::<Vec<_>>();
        self.s().set_notifications(model(list));
    }

    fn tick_meters(&self) {
        let s = self.s();
        let (running, started) = {
            let l = lock(&self.state.live);
            (l.phase == LivePhase::Running, l.started)
        };
        if running {
            if let Some(cap) = &self.handles.borrow().live_capture {
                let level = cap.meter.level();
                let bars = cap.meter.bars();
                let changed = *self.last_bars.borrow() != bars;
                if changed {
                    s.set_live_bars(model(bars.clone()));
                    *self.last_bars.borrow_mut() = bars;
                }
                if (level - s.get_live_level()).abs() > 0.004 {
                    s.set_live_level(level);
                }
                let dropped = cap.meter.dropped.load(std::sync::atomic::Ordering::Relaxed);
                if dropped > 0 && s.get_live_note().is_empty() {
                    s.set_live_note(ss(format!("{dropped} audio blocks skipped — recognition could not keep up")));
                }
            }
            let e = started.elapsed().as_secs_f64();
            let timer = format!("{:02}:{:02}:{:02}", (e / 3600.0) as u32, ((e / 60.0) as u32) % 60, (e as u32) % 60);
            if s.get_live_timer().as_str() != timer {
                s.set_live_timer(ss(timer));
            }
        }
        if let Some(cap) = &self.handles.borrow().test_capture {
            s.set_as_level(cap.meter.level());
        }
        let mut h = self.handles.borrow_mut();
        if let Some(p) = &h.playback {
            let total = p.total_secs();
            let pos = p.position_secs();
            s.set_tx_position(ss(crate::audio::format_clock(pos)));
            s.set_tx_position_f(if total > 0.0 { (pos / total) as f32 } else { 0.0 });
            if p.is_finished() {
                h.playback = None;
                drop(h);
                s.set_tx_playing(false);
            }
        }
    }

    fn tick_perf(&self) {
        let s = self.s();
        let sm = self.state.perf.sample();
        s.set_sys_cpu(sm.sys_cpu);
        s.set_sys_mem(sm.sys_mem);
        s.set_sys_disk(sm.disk_used);
        s.set_perf_cpu(sm.sys_cpu);
        s.set_perf_mem(sm.sys_mem);
        s.set_perf_app_cpu(ss(format!("{:.1} %", sm.app_cpu * 100.0)));
        s.set_perf_app_mem(ss(performance::fmt_bytes(sm.app_mem)));
        s.set_perf_threads(ss(self.state.settings().effective_threads().to_string()));
        s.set_perf_history(model(self.state.perf.history()));
        s.set_perf_uptime(ss(crate::audio::format_clock(self.state.perf.uptime())));
        s.set_perf_rtf(ss(self.state.db.last_rtf().ok().flatten().map(|r| format!("{r:.1}")).unwrap_or_else(|| "—".into())));
        let busy = lock(&self.state.tx).busy || lock(&self.state.live).phase == LivePhase::Running;
        s.set_engine_busy(busy);
        s.set_engine_status(ss(match (lock(&self.state.live).phase == LivePhase::Running, lock(&self.state.tx).busy) {
            (true, _) => "Listening",
            (false, true) => "Transcribing",
            _ => "Ready",
        }));
        s.set_mdl_active(ss(self.state.engine.active_label()));
    }

    // ------------------------------------------------------------------ refresh helpers
    fn installed_packs(&self) -> Vec<&'static str> {
        PACKS.iter().filter(|p| p.kind == PackKind::Recognizer && self.state.store.state_of(p) == InstallState::Installed).map(|p| p.id).collect()
    }

    fn refresh_languages(&self) {
        let s = self.s();
        let installed = self.installed_packs();
        let chips = crate::language::LANGUAGES.iter().map(|l| LanguageChip { code: ss(l.code), name: ss(l.name), installed: installed.contains(&l.pack), ..Default::default() }).collect::<Vec<_>>();
        s.set_languages(model(chips));
        let avail = self.state.engine.installed_languages();
        let names: Vec<SharedString> = avail.iter().map(|l| ss(l.name)).collect();
        let saved = self.state.settings().language;
        let idx = avail.iter().position(|l| Some(l.code) == saved.as_deref()).unwrap_or(0).min(avail.len().saturating_sub(1)) as i32;
        s.set_live_langs(model(names.clone()));
        s.set_tx_langs(model(names));
        if s.get_live_lang_idx() != idx {
            s.set_live_lang_idx(idx);
            s.set_tx_lang_idx(idx);
        }
        let infos = crate::language::LANGUAGES.iter().map(|l| LangInfo { code: ss(l.code), name: ss(l.name), model: ss(models::pack(l.pack).map(|p| p.name).unwrap_or("")), installed: installed.contains(&l.pack), ..Default::default() }).collect::<Vec<_>>();
        s.set_lang_items(model(infos));
    }

    fn selected_lang(&self, idx: i32) -> Option<String> {
        let avail = self.state.engine.installed_languages();
        avail.get(idx.max(0) as usize).map(|l| l.code.to_string()).or_else(|| crate::language::LANGUAGES.first().map(|l| l.code.to_string()))
    }

    fn device_names(&self) -> Vec<capture::InputDevice> {
        capture::list_input_devices()
    }

    fn refresh_devices(&self) {
        let devices = self.device_names();
        let saved = self.state.settings().device_name.clone();
        let idx = devices.iter().position(|d| Some(&d.name) == saved.as_ref()).or_else(|| devices.iter().position(|d| d.is_default));
        let names: Vec<SharedString> = devices.iter().map(|d| ss(if d.description.is_empty() { d.name.clone() } else { format!("{} — {}", d.name, d.description) })).collect();
        let s = self.s();
        s.set_live_devices(model(names.clone()));
        s.set_as_devices(model(names));
        let i = idx.map(|i| i as i32).unwrap_or(-1);
        s.set_live_device_idx(i);
        s.set_as_device_idx(i);
        s.set_as_device_info(ss(match idx.and_then(|i| devices.get(i)) {
            Some(d) if !d.description.is_empty() => d.description.clone(),
            Some(_) => "Default microphone".into(),
            None => "No microphone found".into(),
        }));
    }

    fn refresh_dashboard(&self) {
        let s = self.s();
        let stats = self.state.db.stats().unwrap_or_default();
        s.set_has_records(stats.total > 0);
        s.set_kpi_total(ss(stats.total.to_string()));
        s.set_kpi_lang(ss(stats.last_lang.as_deref().map(crate::language::display_name).unwrap_or_else(|| "—".into())));
        s.set_kpi_lang_auto(stats.last_lang_auto);
        s.set_kpi_total_trend(ss(trend(stats.total as f64, stats.total_prev7 as f64)));
        s.set_kpi_audio(ss(format_duration_long(stats.audio_secs)));
        s.set_kpi_audio_trend(ss(trend(stats.audio_secs, stats.audio_prev7)));
        s.set_kpi_wpm(ss(stats.wpm.map(|w| format!("{w:.1} WPM")).unwrap_or_else(|| "—".into())));
        s.set_kpi_days(model(stats.per_day.to_vec()));
        s.set_kpi_wpm_history(model(stats.wpm_per_day.to_vec()));
        let max_day = stats.per_day.iter().cloned().fold(0f32, f32::max);
        let today = stats.per_day.last().copied().unwrap_or(0.0);
        s.set_kpi_audio_week_frac(if max_day > 0.0 { today / max_day } else { 0.0 });
        self.refresh_dashboard_recent();
    }

    fn refresh_dashboard_recent(&self) {
        let items = self.state.db.list_transcriptions("", 3, 0).unwrap_or_default();
        self.s().set_recent(model(items.iter().map(history_item).collect()));
    }

    fn refresh_history(&self) {
        let q = self.s().get_hist_query().to_string();
        let total = self.state.db.count_transcriptions(&q).unwrap_or(0);
        let items = self.state.db.list_transcriptions(&q, 300, 0).unwrap_or_default();
        let s = self.s();
        s.set_hist_items(model(items.iter().map(history_item).collect()));
        s.set_hist_summary(ss(if total == 0 { "No transcriptions".into() } else { format!("{total} transcription{}", if total == 1 { "" } else { "s" }) }));
    }

    fn refresh_models(&self) {
        let items = PACKS
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let downloading = self.state.store.is_downloading(p.id);
                let state = if downloading { "downloading" } else { match self.state.store.state_of(p) { InstallState::Installed => "installed", InstallState::NotInstalled => "not-installed", InstallState::Corrupted => "corrupted" } };
                let size = std::fs::metadata(self.state.store.path_of(p)).map(|m| m.len()).unwrap_or(p.size_bytes);
                let langs = crate::language::by_pack(p.id).map(|l| l.name).collect::<Vec<_>>();
                ModelItem {
                    id: i as i32,
                    name: ss(p.name),
                    langs: ss(if langs.is_empty() { match p.kind { PackKind::Vad => "Required by every recognizer".to_string(), PackKind::Lid => "78 languages, ~4 MB".to_string(), PackKind::Para => "Adds paragraph breaks to long transcripts".to_string(), PackKind::Recognizer => String::new() } } else { langs.join(" · ") }),
                    size: ss(performance::fmt_bytes(size)),
                    state: ss(state),
                    installed: state == "installed",
                    progress: self.state.store.progress_of(p.id).map(|d| d.fraction()).unwrap_or(0.0),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        self.s().set_mdl_items(model(items));
        self.s().set_mdl_storage(ss(performance::fmt_bytes(self.state.store.storage_used())));
    }

    fn refresh_settings(&self) {
        let st = self.state.settings();
        let s = self.s();
        s.set_cfg_autostart(st.autostart && crate::windows::autostart_enabled());
        s.set_cfg_start_minimized(st.start_minimized);
        s.set_cfg_close_to_tray(st.close_to_tray);
        s.set_cfg_low_cpu(st.low_cpu);
        s.set_cfg_auto_detect(st.auto_detect);
        s.set_cfg_threads(st.threads as i32);
        s.set_cfg_beam(st.beam as i32);
        s.set_as_input_gain(st.input_gain);
        s.set_as_buffer_ms(st.buffer_ms as i32);
        s.set_cfg_autostart_supported(crate::windows::AUTOSTART_SUPPORTED);
        s.set_cfg_data_dir(ss(self.state.data_dir.to_string_lossy().to_string()));
        let n = self.state.db.stats().map(|s| s.total).unwrap_or(0);
        s.set_cfg_record_count(ss(n.to_string()));
        s.set_cfg_db_size(ss(performance::fmt_bytes(self.state.db.size_bytes())));
        s.set_live_auto_detect(st.auto_detect);
        s.set_tx_auto_detect(st.auto_detect);
        s.set_live_model_hint(ss(if st.auto_detect { "Language is detected automatically from your speech (TinyLID).".to_string() } else { format!("Model: {}", self.state.engine.active_label()) }));
    }

    // ------------------------------------------------------------------ navigation / clipboard
    fn nav(&self, page: i32) {
        let s = self.s();
        s.set_current_page(page);
        s.set_notifications_open(false);
        match page {
            0 => self.refresh_dashboard(),
            4 => self.refresh_history(),
            5 => self.refresh_models(),
            6 => self.refresh_languages(),
            9 => self.refresh_settings(),
            _ => {}
        }
    }

    fn copy_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text.to_string())) {
            Ok(()) => self.state.notify("Copied to clipboard", 1),
            Err(e) => self.state.notify(format!("Clipboard error: {e}"), 2),
        }
    }

    fn confirm(&self, title: &str, text: &str) -> bool {
        rfd::MessageDialog::new().set_title(title).set_description(text).set_buttons(rfd::MessageButtons::YesNo).set_level(rfd::MessageLevel::Warning).show() == rfd::MessageDialogResult::Yes
    }

    fn save_dialog(&self, name: &str) -> Option<(PathBuf, export::Format)> {
        let path = rfd::FileDialog::new().add_filter("Plain text", &["txt"]).add_filter("Subtitles", &["srt", "vtt"]).add_filter("JSON (words & timestamps)", &["json"]).set_file_name(name).save_file()?;
        let path = if path.extension().is_none() { path.with_extension("txt") } else { path };
        let fmt = export::Format::from_path(&path)?;
        Some((path, fmt))
    }

    // ------------------------------------------------------------------ live typing
    fn live_start(&self) {
        if lock(&self.state.live).phase == LivePhase::Running {
            return;
        }
        let devices = self.device_names();
        if devices.is_empty() {
            self.state.notify("No microphone found — connect one and refresh in Audio Settings", 2);
            return;
        }
        let settings = self.state.settings();
        let auto = self.s().get_live_auto_detect();
        if auto && !self.state.engine.lid_available() {
            self.state.notify("Auto-detect needs the Language identifier model — download it in Model Manager", 2);
            return;
        }
        let lang = if auto { None } else { self.selected_lang(self.s().get_live_lang_idx()) };
        if let Some(code) = &lang {
            if let Err(e) = self.state.engine.recognizer_for(code) {
                self.state.notify(e.to_string(), 2);
                return;
            }
        }
        let dev_idx = self.s().get_live_device_idx();
        let device = devices.get(dev_idx.max(0) as usize).map(|d| d.name.clone()).or(settings.device_name.clone());
        let (audio_tx, audio_rx) = sync_channel::<Vec<f32>>(capture::AUDIO_CHANNEL_CAP);
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<live::LiveCommand>();
        let engine = self.state.engine.clone();
        let ev = self.state.events.clone();
        let opts = live::LiveOptions { language: lang.clone(), low_cpu: settings.low_cpu };
        let spawned = std::thread::Builder::new().name("live-asr".into()).spawn(move || {
            let (etx, erx) = std::sync::mpsc::channel::<live::LiveEvent>();
            std::thread::spawn(move || {
                for e in erx {
                    if ev.send(AppEvent::Live(e)).is_err() {
                        break;
                    }
                }
            });
            // Audio blocks arrive on a dedicated thread and are forwarded as commands, so the worker
            // only ever blocks on one channel.
            std::thread::spawn(move || {
                while let Ok(block) = audio_rx.recv() {
                    if cmd_tx.send(live::LiveCommand::Audio(block)).is_err() {
                        break;
                    }
                }
                let _ = cmd_tx.send(live::LiveCommand::Stop);
            });
            live::run(engine, opts, cmd_rx, etx);
        });
        if spawned.is_err() {
            self.state.notify("Could not start the recognition thread", 2);
            return;
        }
        let on_err = {
            let ev = self.state.events.clone();
            Arc::new(move |e: capture::CaptureError| {
                let _ = ev.send(AppEvent::LiveCaptureError(e.to_string()));
            })
        };
        let cap = capture::start(&capture::CaptureOptions { device: device.clone(), gain: settings.input_gain, block_ms: settings.buffer_ms }, audio_tx.clone(), on_err);
        match cap {
            Ok(c) => self.handles.borrow_mut().live_capture = Some(c),
            Err(e) => {
                self.state.notify(format!("Microphone error: {e}"), 2);
                return;
            }
        }
        {
            let mut l = lock(&self.state.live);
            l.phase = LivePhase::Running;
            l.started = Instant::now();
            l.audio_tx = Some(audio_tx.clone());
            l.final_text.clear();
            l.partial_text.clear();
            l.words.clear();
            l.saved_record = None;
            l.paused = false;
            l.lang = lang.clone().unwrap_or_default();
            l.auto_detected = false;
        }
        let s = self.s();
        s.set_live_state(ss("loading"));
        s.set_live_status(ss("Starting…"));
        s.set_live_note(ss(""));
        s.set_live_final(ss(""));
        s.set_live_partial(ss(""));
        s.set_live_timer(ss("00:00:00"));
        self.last_bars.borrow_mut().clear();
        self.state.update_settings(|g| {
            g.auto_detect = auto;
            if let Some(d) = device {
                g.device_name = Some(d);
            }
            if let Some(l) = lang {
                g.language = Some(l);
            }
        });
    }

    fn live_pause_resume(&self) {
        let h = self.handles.borrow();
        let Some(cap) = h.live_capture.as_ref() else { return };
        let paused = lock(&self.state.live).paused;
        if paused {
            cap.resume();
            let cmd = {
                let mut l = lock(&self.state.live);
                l.paused = false;
                l.cmd.clone()
            };
            if let Some(c) = cmd {
                let _ = c.send(live::LiveCommand::Resume);
            }
            self.s().set_live_state(ss("recording"));
        } else {
            cap.pause();
            let cmd = {
                let mut l = lock(&self.state.live);
                l.paused = true;
                l.cmd.clone()
            };
            if let Some(c) = cmd {
                let _ = c.send(live::LiveCommand::Pause);
            }
            self.s().set_live_state(ss("paused"));
        }
    }

    fn stop_capture_only(&self) {
        self.handles.borrow_mut().live_capture = None;
        if let Some(l) = self.state.live.lock().ok().map(|mut g| {
            g.audio_tx = None;
            g.phase = LivePhase::Idle
        }) {
            let _ = l;
        }
    }

    fn live_stop(&self) {
        self.stop_live(true);
    }

    /// Stop recording: release the microphone and ask the worker to finish.
    fn stop_live(&self, notify: bool) {
        let running = lock(&self.state.live).phase == LivePhase::Running;
        if !running {
            return;
        }
        self.handles.borrow_mut().live_capture = None; // drops the stream → audio stops now
        let cmd = {
            let mut l = lock(&self.state.live);
            l.phase = LivePhase::Idle;
            l.paused = false;
            l.audio_tx = None;
            l.cmd.take()
        };
        if let Some(c) = cmd {
            let _ = c.send(live::LiveCommand::Stop);
        }
        let s = self.s();
        s.set_live_state(ss("idle"));
        s.set_live_status(ss("Microphone off"));
        s.set_live_level(0.0);
        s.set_live_bars(model(vec![0.0; 24]));
        if !notify {
            s.set_live_note(ss(""));
        }
    }

    fn live_clear(&self) {
        if lock(&self.state.live).phase == LivePhase::Running {
            return;
        }
        {
            let mut l = lock(&self.state.live);
            l.final_text.clear();
            l.partial_text.clear();
            l.words.clear();
            l.saved_record = None;
        }
        let s = self.s();
        s.set_live_final(ss(""));
        s.set_live_partial(ss(""));
        s.set_live_note(ss(""));
        s.set_live_timer(ss("00:00:00"));
    }

    fn live_copy(&self) {
        let l = lock(&self.state.live);
        let text = if l.partial_text.is_empty() { l.final_text.clone() } else { format!("{} {}", l.final_text, l.partial_text) };
        drop(l);
        self.copy_text(text.trim());
    }

    fn live_save(&self) {
        let l = lock(&self.state.live);
        if l.final_text.trim().is_empty() || l.saved_record.is_some() || l.phase == LivePhase::Running {
            return;
        }
        let rec = self.save_live_record(&l);
        drop(l);
        match rec {
            Ok(r) => {
                lock(&self.state.live).saved_record = Some(r.id);
                self.state.notify("Saved to History", 1);
                self.refresh_dashboard();
            }
            Err(e) => self.state.notify(format!("Could not save transcript: {e}"), 2),
        }
    }

    fn save_live_record(&self, l: &crate::app::state::LiveState) -> crate::database::Result<TranscriptionRecord> {
        let name = format!("Live session · {}", crate::database::timefmt::display(&crate::database::timefmt::now_iso()));
        self.state.db.insert_transcription(&NewTranscription {
            name,
            kind: 0,
            lang: l.lang.clone(),
            auto_detected: l.auto_detected,
            words: l.words.clone(),
            duration_secs: if l.recorded_secs > 0.0 { l.recorded_secs } else { l.started.elapsed().as_secs_f64() },
            source_path: None,
            source_size: 0,
            text: Some(l.final_text.clone()),
        })
    }

    fn on_live_event(&self, e: live::LiveEvent) {
        use live::LiveEvent;
        let s = self.s();
        match e {
            LiveEvent::State(st) => {
                s.set_live_state(ss(st));
                s.set_live_status(ss(match st { "recording" => "Listening", "paused" => "Paused", "detecting" => "Detecting language…", "loading" => "Loading model…", _ => "Microphone off" }));
            }
            LiveEvent::Partial(t) => {
                lock(&self.state.live).partial_text = t.clone();
                s.set_live_partial(ss(t));
            }
            LiveEvent::Final(t) => {
                lock(&self.state.live).final_text = t.clone();
                s.set_live_final(ss(t));
            }
            LiveEvent::Status(msg) => s.set_live_note(ss(msg)),
            LiveEvent::Error(msg) => {
                self.state.notify(format!("Recognition error: {msg}"), 2);
                s.set_live_note(ss(msg));
                self.stop_live(false);
            }
            LiveEvent::Finished { text, words, duration_secs, lang, auto_detected } => {
                let saved = {
                    let mut l = lock(&self.state.live);
                    l.final_text = text;
                    l.words = words;
                    l.recorded_secs = duration_secs;
                    l.lang = lang;
                    l.auto_detected = auto_detected;
                    if l.final_text.trim().is_empty() {
                        None
                    } else {
                        self.save_live_record(&l).ok()
                    }
                };
                s.set_live_final(ss(lock(&self.state.live).final_text.clone()));
                s.set_live_partial(ss(""));
                if let Some(r) = saved {
                    lock(&self.state.live).saved_record = Some(r.id);
                    self.state.notify("Live transcript saved to History", 1);
                    self.refresh_dashboard();
                } else {
                    self.state.notify("Nothing recognised", 0);
                }
            }
        }
    }

    fn live_select_device(&self, i: i32) {
        let devices = self.device_names();
        let Some(dev) = devices.get(i.max(0) as usize) else { return };
        let name = dev.name.clone();
        self.state.update_settings(|g| g.device_name = Some(name.clone()));
        self.refresh_devices();
        // Audio device switching while recording: restart capture on the new device, keep the session.
        let running = lock(&self.state.live).phase == LivePhase::Running;
        if running {
            let (tx, paused) = {
                let l = lock(&self.state.live);
                (l.audio_tx.clone(), l.paused)
            };
            if let Some(tx) = tx {
                let settings = self.state.settings();
                let on_err = Arc::new({
                    let ev = self.state.events.clone();
                    move |e: capture::CaptureError| {
                        let _ = ev.send(AppEvent::LiveCaptureError(e.to_string()));
                    }
                });
                let new = capture::start(&capture::CaptureOptions { device: Some(name), gain: settings.input_gain, block_ms: settings.buffer_ms }, tx, on_err);
                match new {
                    Ok(c) => {
                        self.handles.borrow_mut().live_capture = Some(c);
                        if paused {
                            if let Some(cap) = self.handles.borrow().live_capture.as_ref() {
                                cap.pause();
                            }
                        }
                        self.state.notify(format!("Switched microphone to {}", dev.name), 0);
                    }
                    Err(e) => self.state.notify(format!("Microphone error: {e}"), 2),
                }
            }
        }
    }

    fn live_select_lang(&self, i: i32) {
        if let Some(code) = self.selected_lang(i) {
            self.state.update_settings(|g| g.language = Some(code));
        }
    }

    fn live_toggle_auto(&self, v: bool) {
        self.state.update_settings(|g| g.auto_detect = v);
        if v && !self.state.engine.lid_available() {
            self.state.notify("Auto-detect needs the Language identifier model — download it in Model Manager", 2);
        }
        self.refresh_settings();
    }

    // ------------------------------------------------------------------ transcription
    fn tx_browse(&self) {
        let files = rfd::FileDialog::new().add_filter("Audio", decode::SUPPORTED_EXTENSIONS).set_title("Choose audio files").pick_files();
        for p in files.unwrap_or_default() {
            self.enqueue(PathBuf::from(p));
        }
    }

    fn files_dropped(&self, path: SharedString) {
        self.enqueue(PathBuf::from(path.as_str()));
        self.nav(2);
    }

    fn enqueue(&self, path: PathBuf) {
        if !decode::is_supported(&path) {
            self.state.notify(format!("Unsupported file type: {}", decode::file_label(&path)), 2);
            return;
        }
        let item = QueueItem { path, status: QueueStatus::Queued, progress: 0.0, duration: 0.0, error: String::new(), audio: None, record_id: None, lang: None };
        let auto_select = lock(&self.state.tx).active.is_none();
        lock(&self.state.tx).queue.push(item);
        self.refresh_queue();
        if auto_select {
            self.tx_select(0);
        }
    }

    fn refresh_queue(&self) {
        let items = lock(&self.state.tx).queue.clone();
        let files = items
            .iter()
            .map(|q| TxFile {
                path: ss(q.path.to_string_lossy().to_string()),
                name: ss(q.name()),
                status: ss(q.status.label()),
                progress: q.progress,
                duration: ss(if q.duration > 0.0 { crate::audio::format_duration_short(q.duration) } else { "—".into() }),
                error: ss(&q.error),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let s = self.s();
        s.set_tx_files(model(files));
        s.set_tx_active_idx(lock(&self.state.tx).active.map(|i| i as i32).unwrap_or(-1));
    }

    fn tx_select(&self, i: i32) {
        let idx = i.max(0) as usize;
        {
            let mut tx = lock(&self.state.tx);
            if idx >= tx.queue.len() {
                return;
            }
            tx.active = Some(idx);
        }
        self.refresh_queue();
        self.decode_active_if_needed();
        self.show_active_file();
    }

    fn show_active_file(&self) {
        let s = self.s();
        let (audio, record_id, name) = {
            let tx = lock(&self.state.tx);
            let idx = tx.active.unwrap_or(0);
            let item = &tx.queue[idx];
            (item.audio.clone(), item.record_id, item.name())
        };
        s.set_tx_active_name(ss(name));
        s.set_tx_can_play(audio.is_some());
        if let Some(a) = &audio {
            s.set_tx_waveform(model(a.waveform(64)));
            s.set_tx_duration(ss(crate::audio::format_clock(a.duration_secs)));
            s.set_tx_position(ss("00:00"));
            s.set_tx_position_f(0.0);
        }
        if let Some(id) = record_id {
            let text = self.state.db.get_transcription(id).ok().flatten().map(|r| export::plain_text(&r)).unwrap_or_default();
            s.set_tx_transcript(ss(text));
        } else {
            s.set_tx_transcript(ss(""));
        }
    }

    fn decode_active_if_needed(&self) {
        let (idx, path, has_audio) = {
            let tx = lock(&self.state.tx);
            let idx = tx.active.unwrap_or(0);
            let item = &tx.queue[idx];
            (idx, item.path.clone(), item.audio.is_some())
        };
        if has_audio {
            return;
        }
        lock(&self.state.tx).queue[idx].status = QueueStatus::Decoding;
        self.refresh_queue();
        let ev = self.state.events.clone();
        std::thread::spawn(move || {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            match decode::decode_file(&path, &cancel, |_| {}) {
                Ok(a) => {
                    let _ = ev.send(AppEvent::File(file::FileEvent::Decoded { path, audio: Arc::new(a) }));
                }
                Err(e) => {
                    let _ = ev.send(AppEvent::File(file::FileEvent::Failed { path, message: e.to_string() }));
                }
            }
        });
    }

    fn tx_remove(&self, i: i32) {
        let idx = i.max(0) as usize;
        let mut tx = lock(&self.state.tx);
        if idx < tx.queue.len() {
            tx.queue.remove(idx);
            tx.active = tx.queue.is_empty().then(|| None).unwrap_or(Some(0));
        }
        drop(tx);
        self.refresh_queue();
        self.show_active_file();
    }

    fn tx_clear(&self) {
        let busy = lock(&self.state.tx).busy;
        if busy {
            return;
        }
        {
            let mut tx = lock(&self.state.tx);
            tx.queue.clear();
            tx.active = None;
            tx.active_audio = None;
        }
        self.handles.borrow_mut().playback = None;
        let s = self.s();
        s.set_tx_transcript(ss(""));
        s.set_tx_status(ss("No files queued"));
        s.set_tx_progress(0.0);
        s.set_tx_playing(false);
        self.refresh_queue();
    }

    fn tx_transcribe(&self) {
        let auto = self.s().get_tx_auto_detect();
        let lang = if auto { None } else { self.selected_lang(self.s().get_tx_lang_idx()) };
        if auto && !self.state.engine.lid_available() {
            self.state.notify("Auto-detect needs the Language identifier model — download it in Model Manager", 2);
            return;
        }
        if let Some(code) = &lang {
            if let Err(e) = self.state.engine.recognizer_for(code) {
                self.state.notify(e.to_string(), 2);
                return;
            }
        }
        let tasks = {
            let mut tx = lock(&self.state.tx);
            if tx.busy {
                return;
            }
            let tasks: Vec<FileTask> = tx
                .queue
                .iter()
                .filter(|q| matches!(q.status, QueueStatus::Queued | QueueStatus::Error | QueueStatus::Cancelled))
                .map(|q| FileTask { path: q.path.clone(), language: lang.clone(), auto_detect: auto })
                .collect();
            if tasks.is_empty() {
                return;
            }
            for q in tx.queue.iter_mut() {
                if matches!(q.status, QueueStatus::Queued | QueueStatus::Error | QueueStatus::Cancelled) {
                    q.status = QueueStatus::Queued;
                    q.error.clear();
                    q.progress = 0.0;
                }
            }
            let control = Arc::new(file::JobControl::new());
            tx.control = Some(control.clone());
            tx.busy = true;
            tx.paused = false;
            tasks
        };
        self.refresh_queue();
        let (engine, db, ev) = (self.state.engine.clone(), self.state.db.clone(), self.state.events.clone());
        let control = lock(&self.state.tx).control.clone().unwrap();
        std::thread::Builder::new()
            .name("file-asr".into())
            .spawn(move || {
                let (etx, erx) = std::sync::mpsc::channel::<file::FileEvent>();
                std::thread::spawn(move || {
                    for e in erx {
                        if ev.send(AppEvent::File(e)).is_err() {
                            break;
                        }
                    }
                });
                let ctl = file::JobControl { cancel: control.cancel.clone(), gate: control.gate.clone() };
                file::run_queue(engine, db, tasks, ctl, etx);
            })
            .expect("spawn file-asr");
    }

    fn tx_cancel(&self) {
        if let Some(c) = lock(&self.state.tx).control.clone() {
            c.cancel();
        }
    }

    fn tx_pause_resume(&self) {
        let paused = !lock(&self.state.tx).paused;
        if let Some(c) = lock(&self.state.tx).control.clone() {
            c.gate.set(paused);
            lock(&self.state.tx).paused = paused;
            self.s().set_tx_status(ss(if paused { "Paused" } else { "Transcribing…" }));
        }
    }

    fn on_file_event(&self, e: file::FileEvent) {
        use file::FileEvent;
        let s = self.s();
        match e {
            FileEvent::Decoded { path, audio } => {
                let mut tx = lock(&self.state.tx);
                if let Some(q) = tx.queue.iter_mut().find(|q| q.path == path) {
                    q.duration = audio.duration_secs;
                    if q.audio.is_none() {
                        q.audio = Some(audio);
                    }
                    if q.status == QueueStatus::Decoding {
                        q.status = QueueStatus::Queued;
                    }
                }
                drop(tx);
                self.refresh_queue();
                self.show_active_file();
            }
            FileEvent::Progress { path, fraction } => {
                let mut tx = lock(&self.state.tx);
                if let Some(q) = tx.queue.iter_mut().find(|q| q.path == path) {
                    q.progress = fraction;
                    q.status = if fraction >= 1.0 { q.status } else { QueueStatus::Transcribing };
                }
                let overall = {
                    let done = tx.queue.iter().map(|q| if matches!(q.status, QueueStatus::Done) { 1.0 } else { q.progress }).sum::<f32>();
                    (done / tx.queue.len().max(1) as f32).min(1.0)
                };
                drop(tx);
                s.set_tx_progress(overall);
                self.refresh_queue();
            }
            FileEvent::Status(msg) => s.set_tx_status(ss(msg)),
            FileEvent::Done { path, record_id, text, lang, auto_detected, .. } => {
                let is_active = {
                    let mut tx = lock(&self.state.tx);
                    let mut active = false;
                    if let Some(q) = tx.queue.iter_mut().find(|q| q.path == path) {
                        q.status = QueueStatus::Done;
                        q.progress = 1.0;
                        q.record_id = Some(record_id);
                        q.lang = Some(lang.clone());
                        active = tx.active.map(|i| tx.queue[i].path == path).unwrap_or(false);
                    }
                    active
                };
                if is_active {
                    s.set_tx_transcript(ss(text));
                }
                if auto_detected {
                    self.state.notify(format!("Language detected: {}", crate::language::display_name(&lang)), 0);
                }
                self.state.notify(format!("Transcribed {}", crate::audio::decode::file_label(&path)), 1);
                self.refresh_queue();
                self.refresh_dashboard();
            }
            FileEvent::Failed { path, message } => {
                lock(&self.state.tx).queue.iter_mut().find(|q| q.path == path).map(|q| {
                    q.status = QueueStatus::Error;
                    q.error = message.clone();
                });
                self.state.notify(format!("{}: {message}", crate::audio::decode::file_label(&path)), 2);
                self.refresh_queue();
            }
            FileEvent::Cancelled { path } => {
                lock(&self.state.tx).queue.iter_mut().find(|q| q.path == path).map(|q| q.status = QueueStatus::Cancelled);
                self.refresh_queue();
            }
            FileEvent::Idle => {
                let mut tx = lock(&self.state.tx);
                tx.busy = false;
                tx.paused = false;
                tx.control = None;
                drop(tx);
                s.set_tx_status(ss(if s.get_tx_files().row_count() == 0 { "No files queued" } else { "Queue complete" }));
                s.set_tx_progress(1.0);
                self.tick_perf();
            }
        }
    }

    fn tx_export(&self, _hint: SharedString) {
        let id = {
            let tx = lock(&self.state.tx);
            tx.active.and_then(|i| tx.queue.get(i)).and_then(|q| q.record_id)
        };
        let Some(id) = id else {
            self.state.notify("Transcribe a file before exporting", 0);
            return;
        };
        self.export_record(id, "transcript");
    }

    fn tx_play(&self) {
        let mut h = self.handles.borrow_mut();
        if let Some(p) = &h.playback {
            if p.is_paused() {
                p.set_paused(false);
                self.s().set_tx_playing(true);
            } else {
                p.set_paused(true);
                self.s().set_tx_playing(false);
            }
            return;
        }
        let audio = {
            let tx = lock(&self.state.tx);
            tx.active.and_then(|i| tx.queue.get(i).and_then(|q| q.audio.clone()))
        };
        let Some(audio) = audio else { return };
        let start = (h.pending_seek * 16_000.0) as u64;
        h.pending_seek = 0.0;
        match Playback::start(Arc::new(audio.samples.clone()), start) {
            Ok(p) => {
                h.playback = Some(p);
                drop(h);
                self.s().set_tx_playing(true);
            }
            Err(e) => {
                drop(h);
                self.state.notify(format!("Playback error: {e}"), 2);
            }
        }
    }

    fn tx_seek(&self, f: f32) {
        let mut h = self.handles.borrow_mut();
        if let Some(p) = &h.playback {
            p.seek((f.clamp(0.0, 1.0) as f64 * p.total_secs() * 16_000.0) as u64);
        } else {
            h.pending_seek = f.clamp(0.0, 1.0) as f64;
            let total = {
                let tx = lock(&self.state.tx);
                tx.active.and_then(|i| tx.queue.get(i)).and_then(|q| q.audio.as_ref()).map(|a| a.duration_secs).unwrap_or(0.0)
            };
            drop(h);
            let s = self.s();
            s.set_tx_position_f(f.clamp(0.0, 1.0));
            s.set_tx_position(ss(crate::audio::format_clock(f as f64 * total)));
        }
    }

    fn tx_open_editor(&self) {
        let id = lock(&self.state.tx).active.and_then(|i| lock(&self.state.tx).queue.get(i).and_then(|q| q.record_id));
        if let Some(id) = id {
            self.open_in_editor(id);
            self.nav(3);
        }
    }

    fn tx_select_lang(&self, i: i32) {
        self.live_select_lang(i);
    }

    fn tx_toggle_auto(&self, v: bool) {
        self.live_toggle_auto(v);
    }

    // ------------------------------------------------------------------ editor
    fn open_in_editor(&self, id: i64) {
        let Ok(Some(r)) = self.state.db.get_transcription(id) else {
            self.state.notify("Transcript not found", 2);
            return;
        };
        let segments = segments_of(&r);
        {
            let mut ed = lock(&self.state.editor);
            ed.record_id = Some(r.id);
            ed.title = r.name.clone();
            ed.lang = r.lang.clone();
            ed.meta = format!("{} • {} • {} words • created {}", crate::language::display_name(&r.lang), crate::audio::format_duration_short(r.duration_secs), r.word_count, crate::database::timefmt::display(&r.created_at));
            ed.words = r.words.clone();
            ed.dirty = false;
            ed.undo.clear();
            ed.redo.clear();
            ed.applying = true;
            ed.last_snapshot = None;
            ed.search_pos = 0;
        }
        let s = self.s();
        s.set_ed_title(ss(&r.name));
        s.set_ed_text(ss(export::plain_text(&r)));
        s.set_ed_meta(ss(lock(&self.state.editor).meta.clone()));
        s.set_ed_record_id(id as i32);
        s.set_ed_dirty(false);
        s.set_ed_can_undo(false);
        s.set_ed_can_redo(false);
        s.set_ed_segments(model(segments.iter().map(ss).collect()));
        s.set_ed_match_info(ss(""));
        lock(&self.state.editor).applying = false;
    }

    fn ed_text_changed(&self, _t: SharedString) {
        let now = Instant::now();
        let mut ed = lock(&self.state.editor);
        if ed.applying {
            return;
        }
        let should_snapshot = match ed.last_snapshot {
            None => true,
            Some(last) => now.duration_since(last) > Duration::from_millis(600),
        };
        if should_snapshot {
            let current = self.s().get_ed_text().to_string();
            if ed.undo.last().map(|l| l != &current).unwrap_or(true) {
                ed.undo.push(current);
                if ed.undo.len() > 100 {
                    ed.undo.remove(0);
                }
            }
            ed.redo.clear();
            ed.last_snapshot = Some(now);
        }
        let dirty = ed.dirty;
        ed.dirty = true;
        let (can_undo, can_redo) = (!ed.undo.is_empty(), !ed.redo.is_empty());
        drop(ed);
        let s = self.s();
        if !dirty {
            s.set_ed_dirty(true);
        }
        s.set_ed_can_undo(can_undo);
        s.set_ed_can_redo(can_redo);
    }

    fn ed_apply_text(&self, text: String) {
        {
            let mut ed = lock(&self.state.editor);
            ed.applying = true;
            ed.dirty = true;
            ed.undo.push(self.s().get_ed_text().to_string());
            if ed.undo.len() > 100 {
                ed.undo.remove(0);
            }
            ed.redo.clear();
            ed.last_snapshot = Some(Instant::now());
        }
        let s = self.s();
        s.set_ed_text(ss(&text));
        s.set_ed_dirty(true);
        s.set_ed_can_undo(!lock(&self.state.editor).undo.is_empty());
        s.set_ed_can_redo(false);
        lock(&self.state.editor).applying = false;
    }

    fn ed_copy_all(&self) {
        self.copy_text(&self.s().get_ed_text());
    }

    fn ed_copy_selection(&self, a: i32, b: i32) {
        let text = self.s().get_ed_text().to_string();
        let (a, b) = (a.min(b).max(0) as usize, a.max(b).max(0) as usize);
        if a == b || b > text.len() {
            self.state.notify("Select some text first", 0);
            return;
        }
        let (a, b) = (floor_char(&text, a), floor_char(&text, b));
        self.copy_text(&text[a..b]);
    }

    fn ed_save(&self) {
        let id = lock(&self.state.editor).record_id;
        let Some(id) = id else { return };
        let text = self.s().get_ed_text().to_string();
        match self.state.db.update_transcription_text(id, &text) {
            Ok(()) => {
                lock(&self.state.editor).dirty = false;
                self.s().set_ed_dirty(false);
                self.state.notify("Transcript saved", 1);
                self.refresh_dashboard();
            }
            Err(e) => self.state.notify(format!("Could not save: {e}"), 2),
        }
    }

    fn ed_export(&self, _hint: SharedString) {
        if let Some(id) = lock(&self.state.editor).record_id {
            let name = lock(&self.state.editor).title.clone();
            self.export_record(id, &name);
        }
    }

    fn export_record(&self, id: i64, name: &str) {
        let Some((path, fmt)) = self.save_dialog(&format!("{}.{}", name.trim_end_matches(|c: char| !c.is_alphanumeric() && c != ' '), "txt")) else { return };
        let Some(rec) = self.state.db.get_transcription(id).ok().flatten() else { return };
        let rec = if lock(&self.state.editor).record_id == Some(id) {
            let mut r = rec;
            r.text = self.s().get_ed_text().to_string();
            r
        } else {
            rec
        };
        match export::write(&rec, fmt, &path) {
            Ok(()) => self.state.notify(format!("Exported {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), 1),
            Err(e) => self.state.notify(format!("Export failed: {e}"), 2),
        }
    }

    fn ed_undo(&self) {
        let current = self.s().get_ed_text().to_string();
        let mut ed = lock(&self.state.editor);
        let Some(prev) = ed.undo.pop() else { return };
        if prev == current {
            drop(ed);
            self.ed_undo();
            return;
        }
        ed.redo.push(current);
        ed.applying = true;
        ed.dirty = true;
        let (cu, cr) = (!ed.undo.is_empty(), !ed.redo.is_empty());
        drop(ed);
        let s = self.s();
        s.set_ed_text(ss(prev));
        s.set_ed_can_undo(cu);
        s.set_ed_can_redo(cr);
        lock(&self.state.editor).applying = false;
    }

    fn ed_redo(&self) {
        let current = self.s().get_ed_text().to_string();
        let mut ed = lock(&self.state.editor);
        let Some(next) = ed.redo.pop() else { return };
        if next == current {
            drop(ed);
            self.ed_redo();
            return;
        }
        ed.undo.push(current);
        ed.applying = true;
        ed.dirty = true;
        let (cu, cr) = (!ed.undo.is_empty(), !ed.redo.is_empty());
        drop(ed);
        let s = self.s();
        s.set_ed_text(ss(next));
        s.set_ed_can_undo(cu);
        s.set_ed_can_redo(cr);
        lock(&self.state.editor).applying = false;
    }

    fn find_from(&self, text: &str, needle: &str, from: usize) -> Option<usize> {
        if needle.is_empty() {
            return None;
        }
        let hay = text.to_lowercase();
        let n = needle.to_lowercase();
        let byte_from = match char_index_to_byte(text, from) {
            Some(b) => b,
            None => return None,
        };
        hay[byte_from..].find(&n).map(|i| byte_from + i)
    }

    fn ed_search_next(&self) {
        let needle = self.s().get_ed_search().to_string();
        if needle.is_empty() {
            return;
        }
        let text = self.s().get_ed_text().to_string();
        let mut ed = lock(&self.state.editor);
        let total = count_matches(&text, &needle);
        if total == 0 {
            self.s().set_ed_match_info(ss("No matches"));
            ed.search_pos = 0;
            return;
        }
        let from = ed.search_pos;
        let found = self.find_from(&text, &needle, from).or_else(|| self.find_from(&text, &needle, 0));
        let Some(byte) = found else { return };
        let index = count_matches(&text[..byte], &needle);
        ed.search_pos = byte + needle.len().max(1);
        drop(ed);
        let snippet_start = text[..byte].rfind('\n').map(|i| i + 1).unwrap_or(byte.saturating_sub(30));
        let line_end = text[byte..].find('\n').map(|i| byte + i).unwrap_or(text.len());
        let snippet: String = text[snippet_start.max(byte.saturating_sub(30))..line_end].chars().take(80).collect();
        self.s().set_ed_match_info(ss(format!("Match {} of {total}: {snippet}{}", index + 1, if snippet.chars().count() >= 80 { "…" } else { "" })));
    }

    fn ed_replace_one(&self) {
        let (needle, replacement) = (self.s().get_ed_search().to_string(), self.s().get_ed_replace().to_string());
        if needle.is_empty() {
            return;
        }
        let text = self.s().get_ed_text().to_string();
        let from = lock(&self.state.editor).search_pos;
        let found = self.find_from(&text, &needle, from).or_else(|| self.find_from(&text, &needle, 0));
        let Some(byte) = found else {
            self.s().set_ed_match_info(ss("No matches"));
            return;
        };
        let mut next = String::with_capacity(text.len() + replacement.len());
        next.push_str(&text[..byte]);
        next.push_str(&replacement);
        next.push_str(&text[byte + needle.len()..]);
        lock(&self.state.editor).search_pos = byte + replacement.len();
        self.ed_apply_text(next);
        self.ed_search_next();
    }

    fn ed_replace_all(&self) {
        let (needle, replacement) = (self.s().get_ed_search().to_string(), self.s().get_ed_replace().to_string());
        if needle.is_empty() {
            return;
        }
        let text = self.s().get_ed_text().to_string();
        let n = count_matches(&text, &needle);
        if n == 0 {
            self.s().set_ed_match_info(ss("No matches"));
            return;
        }
        let (lower, nl) = (text.to_lowercase(), needle.to_lowercase());
        let mut out = String::with_capacity(text.len());
        let mut i = 0usize;
        while let Some(pos) = lower[i..].find(&nl) {
            let at = i + pos;
            out.push_str(&text[i..at]);
            out.push_str(&replacement);
            i = at + needle.len();
        }
        out.push_str(&text[i..]);
        lock(&self.state.editor).search_pos = 0;
        self.ed_apply_text(out);
        self.s().set_ed_match_info(ss(format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" })));
    }

    fn ed_select_segment(&self, i: i32) {
        let segs = self.s().get_ed_segments();
        let Some(seg) = segs.row_data(i.max(0) as usize) else { return };
        // Segments are formatted "mm:ss  text…"; search for the text to navigate to it.
        let text = seg.splitn(3, ' ').skip(2).collect::<Vec<_>>().join(" ");
        let needle = text.chars().take(40).collect::<String>();
        lock(&self.state.editor).search_pos = 0;
        let s = self.s();
        s.set_ed_search(ss(needle.trim_end_matches('…')));
        self.ed_search_next();
    }

    // ------------------------------------------------------------------ history
    fn hist_search(&self, _q: SharedString) {
        self.refresh_history();
    }

    fn hist_open(&self, id: i32) {
        self.open_in_editor(id as i64);
        self.nav(3);
    }

    fn hist_export(&self, id: i32, _hint: SharedString) {
        let name = self.state.db.get_transcription(id as i64).ok().flatten().map(|r| r.name).unwrap_or_else(|| "transcript".into());
        self.export_record(id as i64, &name);
    }

    fn hist_delete(&self, id: i32) {
        if !self.confirm("Delete transcript", "Delete this transcript permanently?") {
            return;
        }
        match self.state.db.delete_transcription(id as i64) {
            Ok(()) => {
                if lock(&self.state.editor).record_id == Some(id as i64) {
                    lock(&self.state.editor).record_id = None;
                }
                self.state.notify("Transcript deleted", 0);
                self.refresh_history();
                self.refresh_dashboard();
            }
            Err(e) => self.state.notify(format!("Could not delete: {e}"), 2),
        }
    }

    // ------------------------------------------------------------------ models
    fn download_pack(&self, p: &'static models::Pack) {
        let mut chain: Vec<&'static models::Pack> = Vec::new();
        if p.kind == PackKind::Recognizer {
            let vad = PACKS.iter().find(|x| x.kind == PackKind::Vad).expect("vad");
            if self.state.store.state_of(vad) != InstallState::Installed {
                chain.push(vad);
            }
        }
        chain.push(p);
        let store = self.state.store.clone();
        let ev = self.state.events.clone();
        self.state.notify(format!("Downloading {}…", p.name), 0);
        std::thread::spawn(move || {
            for pk in chain {
                let r = store.install(pk);
                let failed = r.is_err();
                let _ = ev.send(AppEvent::Download { id: pk.id.to_string(), result: r });
                if failed {
                    break;
                }
            }
        });
        self.refresh_models();
    }

    fn mdl_download(&self, i: i32) {
        if let Some(p) = PACKS.get(i.max(0) as usize) {
            self.download_pack(p);
        }
    }

    fn mdl_cancel(&self, i: i32) {
        if let Some(p) = PACKS.get(i.max(0) as usize) {
            if let Some(d) = self.state.store.progress_of(p.id) {
                d.cancel();
            }
        }
    }

    fn mdl_remove(&self, i: i32) {
        let Some(p) = PACKS.get(i.max(0) as usize) else { return };
        if lock(&self.state.live).phase == LivePhase::Running {
            self.state.notify("Stop recording before removing models", 2);
            return;
        }
        if !self.confirm("Remove model", &format!("Remove {} from this computer?", p.name)) {
            return;
        }
        match self.state.store.remove(p) {
            Ok(()) => {
                let _ = self.state.db.remove_model_record(p.id);
                self.state.engine.unload_all();
                self.state.notify(format!("Removed {}", p.name), 0);
                self.refresh_models();
                self.refresh_languages();
            }
            Err(e) => self.state.notify(format!("Could not remove model: {e}"), 2),
        }
    }

    fn mdl_verify(&self, i: i32) {
        let Some(p) = PACKS.get(i.max(0) as usize) else { return };
        let store = self.state.store.clone();
        let ev = self.state.events.clone();
        let id = p.id.to_string();
        std::thread::spawn(move || {
            let r = store.verify(p);
            let _ = ev.send(AppEvent::Verified { id, result: r });
        });
    }

    fn mdl_open_dir(&self) {
        let dir = self.state.store.dir().to_path_buf();
        let _ = std::fs::create_dir_all(&dir);
        if let Err(e) = open::that(&dir) {
            self.state.notify(format!("Could not open folder: {e}"), 2);
        }
    }

    fn lang_toggle(&self, i: i32) {
        let Some(l) = crate::language::LANGUAGES.get(i.max(0) as usize) else { return };
        let p = models::pack(l.pack).expect("pack");
        if self.state.store.state_of(p) == InstallState::Installed {
            self.mdl_remove(PACKS.iter().position(|x| x.id == p.id).unwrap_or(0) as i32);
        } else {
            self.download_pack(p);
        }
    }

    // ------------------------------------------------------------------ audio settings
    fn as_select_device(&self, i: i32) {
        if let Some(d) = self.device_names().get(i.max(0) as usize) {
            let name = d.name.clone();
            self.state.update_settings(|g| g.device_name = Some(name));
            self.refresh_devices();
        }
    }

    fn as_refresh(&self) {
        self.refresh_devices();
    }

    fn as_test_level(&self, start: bool) {
        if !start {
            self.handles.borrow_mut().test_capture = None;
            self.s().set_as_level(0.0);
            return;
        }
        let settings = self.state.settings();
        let (tx, _rx) = sync_channel::<Vec<f32>>(4);
        let on_err = Arc::new(|_e: capture::CaptureError| {});
        match capture::start(&capture::CaptureOptions { device: settings.device_name.clone(), gain: settings.input_gain, block_ms: settings.buffer_ms }, tx, on_err) {
            Ok(c) => self.handles.borrow_mut().test_capture = Some(c),
            Err(e) => self.state.notify(format!("Microphone error: {e}"), 2),
        }
    }

    // ------------------------------------------------------------------ performance / settings / data
    fn perf_reset(&self) {
        self.state.perf.clear_history();
        self.tick_perf();
    }

    fn set_change(&self) {
        let s = self.s();
        let before = self.state.settings();
        let after = self.state.update_settings(|g| {
            g.low_cpu = s.get_cfg_low_cpu();
            g.auto_detect = s.get_cfg_auto_detect();
            g.threads = s.get_cfg_threads().max(0) as usize;
            g.beam = match s.get_cfg_beam() {
                1 => 1,
                2 => 2,
                8 => 8,
                _ => 4,
            };
            g.input_gain = s.get_as_input_gain();
            g.buffer_ms = match s.get_as_buffer_ms() {
                100 => 100,
                400 => 400,
                _ => 200,
            };
            g.start_minimized = s.get_cfg_start_minimized();
            g.close_to_tray = s.get_cfg_close_to_tray();
            if s.get_cfg_autostart() != g.autostart {
                g.autostart = s.get_cfg_autostart();
            }
        });
        if after.autostart != before.autostart || (after.autostart && after.start_minimized != before.start_minimized) {
            if let Err(e) = crate::windows::set_autostart(after.autostart, after.start_minimized) {
                self.state.notify(format!("Autostart: {e}"), 2);
            }
        }
        self.refresh_settings();
    }

    fn db_backup(&self) {
        let Some(path) = rfd::FileDialog::new().add_filter("SQLite database", &["db"]).set_file_name("vaani-studio-backup.db").save_file() else { return };
        match self.state.db.backup_to(&path) {
            Ok(()) => self.state.notify(format!("Backup written to {}", path.display()), 1),
            Err(e) => self.state.notify(format!("Backup failed: {e}"), 2),
        }
    }

    fn db_restore(&self) {
        let Some(path) = rfd::FileDialog::new().add_filter("SQLite database", &["db"]).set_title("Choose a Vaani Studio backup").pick_file() else { return };
        if !self.confirm("Restore backup", "Replace all transcripts and settings with the backup?") {
            return;
        }
        match self.state.db.restore_from(&path) {
            Ok(()) => {
                let settings = crate::settings::Settings::load(&self.state.db);
                self.state.update_settings(|g| *g = settings);
                self.state.notify("Backup restored", 1);
                self.refresh_all();
            }
            Err(e) => self.state.notify(format!("Restore failed: {e}"), 2),
        }
    }

    fn db_delete_all(&self) {
        if !self.confirm("Delete all data", "Permanently delete every transcript and audio-file record? Installed models are kept.") {
            return;
        }
        match self.state.db.delete_all_transcriptions() {
            Ok(()) => {
                self.state.notify("All transcripts deleted", 0);
                self.refresh_all();
            }
            Err(e) => self.state.notify(format!("Delete failed: {e}"), 2),
        }
    }

    fn open_url(&self, url: SharedString) {
        if let Err(e) = open::that_detached(url.as_str()) {
            self.state.notify(format!("Could not open link: {e}"), 2);
        }
    }
}

fn trend(current: f64, previous: f64) -> String {
    if previous > 0.0 {
        let pct = ((current - previous) / previous * 100.0).round() as i64;
        format!("{}{pct}%", if pct >= 0 { "↑ +" } else { "↓ " })
    } else if current > 0.0 {
        "↑ new".into()
    } else {
        String::new()
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i.min(s.len())
}

fn char_index_to_byte(s: &str, byte: usize) -> Option<usize> {
    Some(floor_char(s, byte))
}

fn count_matches(hay: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let (h, n) = (hay.to_lowercase(), needle.to_lowercase());
    h.matches(&n).count()
}

/// Timestamped segments for the editor sidebar: one per sentence end or 10 s, whichever comes first.
fn segments_of(r: &TranscriptionRecord) -> Vec<String> {
    let mut out = Vec::new();
    if r.words.is_empty() {
        return out;
    }
    let mut start = r.words[0].start;
    let mut text = String::new();
    for w in &r.words {
        if !text.is_empty() && !w.join {
            text.push(' ');
        }
        text.push_str(&w.text);
        let ends_sentence = w.text.ends_with(['.', '?', '!', '।']);
        if ends_sentence || w.end - start > 10.0 {
            out.push(format!("{}  {}", crate::audio::format_clock(start as f64), text));
            text.clear();
            start = w.end;
        }
    }
    if !text.is_empty() {
        out.push(format!("{}  {}", crate::audio::format_clock(start as f64), text));
    }
    out
}
