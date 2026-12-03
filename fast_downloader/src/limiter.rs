//! Smart speed limiter (Master Spec §6.4) + a process-wide pacer so the
//! limit caps the *aggregate* HTTP rate, not each connection separately.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimiterMode {
    Unlimited,
    Manual(u64),
    SmartActive(u64),
    SmartIdle,
}

impl LimiterMode {
    /// Bytes/sec to enforce; 0 = unlimited.
    pub fn bps(self) -> u64 {
        match self {
            LimiterMode::Manual(b) | LimiterMode::SmartActive(b) => b,
            LimiterMode::Unlimited | LimiterMode::SmartIdle => 0,
        }
    }
}

pub fn effective_limit(
    manual_bps: u64,
    smart_enabled: bool,
    active_bps: u64,
    idle_secs: u64,
    unlock_secs: u64,
) -> LimiterMode {
    if smart_enabled {
        if idle_secs >= unlock_secs.max(1) {
            return LimiterMode::SmartIdle;
        }
        let active = active_bps.max(1);
        let cap = if manual_bps > 0 { active.min(manual_bps) } else { active };
        return LimiterMode::SmartActive(cap);
    }
    if manual_bps > 0 {
        LimiterMode::Manual(manual_bps)
    } else {
        LimiterMode::Unlimited
    }
}

fn rate_text(bps: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bps as f64 >= MB {
        format!("{:.1} MB/s", bps as f64 / MB)
    } else {
        format!("{} KB/s", (bps / 1024).max(1))
    }
}

pub fn limiter_label(mode: LimiterMode) -> String {
    match mode {
        LimiterMode::Unlimited => "Speed Limit: Unlimited".into(),
        LimiterMode::Manual(b) => format!("Speed Limit: {}", rate_text(b)),
        LimiterMode::SmartActive(b) => format!("Smart Limit Active: {}", rate_text(b)),
        LimiterMode::SmartIdle => "Smart Limit: Idle Boost (Unlimited)".into(),
    }
}

/// Upper bound on queued pacing debt, so lowering the limit never stalls for minutes.
const MAX_BACKLOG: Duration = Duration::from_secs(3);

/// Reserve a send slot of `bytes` at `limit_bps` on a shared timeline and
/// return how long the caller must wait. `next_free` is the timeline cursor.
pub fn reserve_slot(next_free: &mut Option<Instant>, now: Instant, bytes: u64, limit_bps: u64) -> Duration {
    if limit_bps == 0 || bytes == 0 {
        return Duration::ZERO;
    }
    let start = next_free.map_or(now, |c| c.max(now));
    let share = Duration::from_nanos(((bytes as u128 * 1_000_000_000) / limit_bps as u128).min(u64::MAX as u128) as u64);
    let mut end = start + share;
    if end.duration_since(now) > MAX_BACKLOG {
        end = now + MAX_BACKLOG;
    }
    *next_free = Some(end);
    end.duration_since(now)
}

static GLOBAL_PACER: Mutex<Option<Instant>> = Mutex::new(None);

/// Await the global pacer for `bytes` (no-op when `limit_bps == 0`).
pub async fn pace(bytes: u64, limit_bps: u64) {
    if limit_bps == 0 || bytes == 0 {
        return;
    }
    let wait = {
        let mut cursor = GLOBAL_PACER.lock().unwrap();
        reserve_slot(&mut cursor, Instant::now(), bytes, limit_bps)
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
}

/// Seconds since the last keyboard / mouse input (Windows); 0 elsewhere.
pub fn idle_seconds() -> u64 {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetTickCount;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        unsafe {
            if GetLastInputInfo(&mut info).as_bool() {
                let now = GetTickCount();
                return (now.wrapping_sub(info.dwTime) / 1000) as u64;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn modes() {
        assert_eq!(effective_limit(0, false, 2 * MB, 0, 300), LimiterMode::Unlimited);
        assert_eq!(effective_limit(5 * MB, false, 2 * MB, 999, 300), LimiterMode::Manual(5 * MB));
        assert_eq!(effective_limit(0, true, 2 * MB, 10, 300), LimiterMode::SmartActive(2 * MB));
        // Manual limit still caps the active-use limit when lower.
        assert_eq!(effective_limit(MB, true, 2 * MB, 10, 300), LimiterMode::SmartActive(MB));
        assert_eq!(effective_limit(MB, true, 2 * MB, 300, 300), LimiterMode::SmartIdle);
        assert_eq!(LimiterMode::SmartIdle.bps(), 0);
        assert_eq!(LimiterMode::Manual(7).bps(), 7);
        assert_eq!(LimiterMode::SmartActive(9).bps(), 9);
    }

    #[test]
    fn labels() {
        assert_eq!(limiter_label(LimiterMode::Unlimited), "Speed Limit: Unlimited");
        assert_eq!(limiter_label(LimiterMode::Manual(5 * MB)), "Speed Limit: 5.0 MB/s");
        assert_eq!(limiter_label(LimiterMode::SmartActive(2 * MB)), "Smart Limit Active: 2.0 MB/s");
        assert_eq!(limiter_label(LimiterMode::SmartActive(512 * 1024)), "Smart Limit Active: 512 KB/s");
        assert_eq!(limiter_label(LimiterMode::SmartIdle), "Smart Limit: Idle Boost (Unlimited)");
    }

    #[test]
    fn pacer_spreads_aggregate_rate() {
        let t0 = Instant::now();
        let mut cursor = None;
        // 1 MB/s: four 256 KB writes at the same instant from four connections
        // must be scheduled 0.25 s apart → last one waits 1.0 s.
        let waits: Vec<Duration> = (0..4).map(|_| reserve_slot(&mut cursor, t0, 256 * 1024, MB)).collect();
        assert_eq!(waits[0], Duration::from_millis(250));
        assert_eq!(waits[3], Duration::from_millis(1000));
        // After the timeline drains, a new write only waits its own share.
        let later = t0 + Duration::from_secs(5);
        assert_eq!(reserve_slot(&mut cursor, later, 512 * 1024, MB), Duration::from_millis(500));
        // Backlog is bounded so a lowered limit never stalls for minutes.
        let mut c2 = None;
        for _ in 0..100 {
            reserve_slot(&mut c2, t0, MB, MB);
        }
        assert!(reserve_slot(&mut c2, t0, MB, MB) <= Duration::from_secs(3));
    }
}
