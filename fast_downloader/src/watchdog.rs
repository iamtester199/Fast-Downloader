//! UI freeze detector: the UI timer beats every tick; a background thread logs
//! when the beats stop (window "Not responding") and in which phase the UI
//! thread was, so a freeze on a user's PC shows up in debug.log / out.log.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

static BEAT_MS: AtomicU64 = AtomicU64::new(0);
static PHASE: AtomicU8 = AtomicU8::new(0);

pub const PHASES: [&str; 8] = [
    "startup",
    "timer: HTTP list",
    "timer: torrent list",
    "timer: finished torrents",
    "timer: list model / selection",
    "timer: inspector",
    "between ticks (a click / window event handler)",
    "timer: status bar",
];

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn beat(phase: u8) {
    BEAT_MS.store(now_ms(), Ordering::Relaxed);
    PHASE.store(phase, Ordering::Relaxed);
}

/// Message to log for the current state (`None` = nothing new to say).
/// `reported` remembers whether the current freeze was already logged.
pub fn check(last_beat_ms: u64, now_ms: u64, phase: u8, reported: &mut bool) -> Option<String> {
    let stalled = now_ms.saturating_sub(last_beat_ms);
    if stalled >= 5_000 && !*reported {
        *reported = true;
        let name = PHASES.get(phase as usize).copied().unwrap_or("?");
        return Some(format!("UI thread not responding for {} s (stuck in: {name})", stalled / 1000));
    }
    if stalled < 1_000 && *reported {
        *reported = false;
        return Some("UI thread responding again".into());
    }
    None
}

pub fn start() {
    beat(0);
    let _ = std::thread::Builder::new().name("ui-watchdog".into()).spawn(|| {
        let mut reported = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let msg = check(BEAT_MS.load(Ordering::Relaxed), now_ms(), PHASE.load(Ordering::Relaxed), &mut reported);
            if let Some(m) = msg {
                crate::logutil::log_warn(&m);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_a_freeze_once_and_the_recovery() {
        let mut r = false;
        assert_eq!(check(10_000, 12_000, 2, &mut r), None, "2 s is fine");
        let m = check(10_000, 16_000, 2, &mut r).expect("frozen 6 s");
        assert!(m.contains("6 s") && m.contains("timer: torrent list"), "{m}");
        assert_eq!(check(10_000, 20_000, 2, &mut r), None, "logged once per freeze");
        let m = check(25_000, 25_100, 6, &mut r).expect("recovered");
        assert!(m.contains("responding again"), "{m}");
        assert_eq!(check(25_000, 25_200, 6, &mut r), None);
    }
}
