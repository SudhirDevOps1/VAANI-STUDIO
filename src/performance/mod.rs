//! CPU and memory monitoring. A background thread samples once per second; the UI timer reads the
//! latest numbers without blocking. Values come from the OS process counters — nothing is invented.

use std::{
    sync::{
        atomic::AtomicU64,
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use sysinfo::{Disks, ProcessesToUpdate, System};

#[derive(Debug, Clone, Default)]
pub struct Sample {
    /// System-wide CPU load, 0..1.
    pub sys_cpu: f32,
    /// System memory in use, 0..1.
    pub sys_mem: f32,
    /// This process's CPU use as a fraction of the whole machine (0..1, may exceed 1 on many cores).
    pub app_cpu: f32,
    /// Resident memory of this process in bytes.
    pub app_mem: u64,
    /// Disk holding the data directory: used fraction, 0..1.
    pub disk_used: f32,
    pub cores: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Idle,
    Busy,
}

pub struct Monitor {
    latest: Mutex<Sample>,
    history: Mutex<std::collections::VecDeque<f32>>,
    started: Instant,
    /// CPU-seconds spent inside TinyASR (for the "recognition" share of app CPU).
    pub infer_secs: AtomicU64,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    pub fn new() -> Self {
        Self { latest: Mutex::new(Sample::default()), history: Mutex::new(std::collections::VecDeque::new()), started: Instant::now(), infer_secs: AtomicU64::new(0) }
    }

    pub fn sample(&self) -> Sample {
        self.latest.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn history(&self) -> Vec<f32> {
        self.history.lock().map(|h| h.iter().copied().collect()).unwrap_or_default()
    }

    pub fn clear_history(&self) {
        if let Ok(mut h) = self.history.lock() {
            h.clear();
        }
    }

    pub fn uptime(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Spawn the sampling thread. `data_dir` selects which disk to report.
    pub fn spawn(self: &Arc<Self>, data_dir: std::path::PathBuf) {
        let mon = self.clone();
        std::thread::Builder::new()
            .name("perf-monitor".into())
            .spawn(move || {
                let mut sys = match System::new_all() {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(error = %e, "sysinfo unavailable");
                        return;
                    }
                };
                let pid = sysinfo::Pid::from_u32(std::process::id());
                let cores = sys.cpus().len().max(1);
                loop {
                    sys.refresh_cpu_all();
                    sys.refresh_memory();
                    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, sysinfo::ProcessRefreshKind::nothing().with_cpu().with_memory());
                    let proc = sys.process(pid);
                    let app_cpu_raw = proc.map(|p| p.cpu_usage()).unwrap_or(0.0) / 100.0;
                    let app_mem = proc.map(|p| p.memory()).unwrap_or(0);
                    let disk_used = {
                        let disks = Disks::new_with_refreshed_list().ok();
                        let best = disks.as_ref().and_then(|d| (&*d).into_iter().filter(|d| data_dir.starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len()));
                        best.map(|d| 1.0 - (d.available_space() as f64 / d.total_space().max(1) as f64) as f32).unwrap_or(0.0)
                    };
                    let s = Sample {
                        sys_cpu: sys.global_cpu_usage() / 100.0,
                        sys_mem: sys.used_memory() as f32 / sys.total_memory().max(1) as f32,
                        app_cpu: app_cpu_raw,
                        app_mem,
                        disk_used,
                        cores,
                    };
                    *mon.latest.lock().unwrap_or_else(|e| e.into_inner()) = s;
                    if let Ok(mut h) = mon.history.lock() {
                        h.push_back(app_cpu_raw.min(1.0));
                        while h.len() > 60 {
                            h.pop_front();
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .expect("spawn perf monitor");
    }
}

/// Format bytes as MB/GB with one decimal.
pub fn fmt_bytes(b: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if b as f64 >= 100.0 * GB {
        format!("{:.0} GB", b as f64 / GB)
    } else if b as f64 >= GB {
        format!("{:.1} GB", b as f64 / GB)
    } else if b as f64 >= 10.0 * MB {
        format!("{:.0} MB", b as f64 / MB)
    } else {
        format!("{:.1} MB", b as f64 / MB)
    }
}

/// Compute the resident set size for benchmarks/tests without sysinfo.
#[cfg(target_os = "linux")]
pub fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(fmt_bytes(512 * 1024), "0.5 MB");
        assert_eq!(fmt_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn rss_is_plausible() {
        let rss = resident_bytes().unwrap();
        assert!(rss > 1_000_000 && rss < 8_000_000_000, "{rss}");
    }
}

/// Resident set size on platforms without `/proc` (the monitor uses sysinfo there instead).
#[cfg(not(target_os = "linux"))]
pub fn resident_bytes() -> Option<u64> {
    None
}
