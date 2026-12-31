//! Audio input/output: capture, decoding, playback and resampling.

pub mod capture;
pub mod decode;
pub mod playback;
pub mod resample;

/// TinyASR works at exactly this rate.
pub const TARGET_RATE: u32 = 16_000;

/// "mm:ss" or "hh:mm:ss" formatting used across the UI.
pub fn format_clock(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    let (h, m, r) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h:02}:{m:02}:{r:02}")
    } else {
        format!("{m:02}:{r:02}")
    }
}

/// Human readable duration for lists ("3 min", "1 h 24 min").
pub fn format_duration_short(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", (s + 59) / 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks() {
        assert_eq!(format_clock(0.0), "00:00");
        assert_eq!(format_clock(65.9), "01:05");
        assert_eq!(format_clock(3661.0), "01:01:01");
        assert_eq!(format_duration_short(30.0), "30 s");
        assert_eq!(format_duration_short(600.0), "10 min");
        assert_eq!(format_duration_short(5040.0), "1 h 24 min");
    }
}
