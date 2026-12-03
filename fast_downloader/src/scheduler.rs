//! Multi-queue scheduler configuration + pure timing / post-action helpers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SchedulerQueue {
    pub name: String,
    pub start_enabled: bool,
    pub start_time: String,
    pub stop_enabled: bool,
    pub stop_time: String,
    /// Monday..Sunday.
    pub days: [bool; 7],
    pub max_concurrent: u32,
    pub periodic_sync_hours: u32,
    pub antivirus_enabled: bool,
    pub antivirus_cmd: String,
    pub auto_extract: bool,
    /// "None" | "Sleep" | "Hibernate" | "Shut Down"
    pub system_action: String,
}

impl Default for SchedulerQueue {
    fn default() -> Self {
        Self {
            name: "Main Queue".into(),
            start_enabled: false,
            start_time: "00:00".into(),
            stop_enabled: false,
            stop_time: "07:00".into(),
            days: [true; 7],
            max_concurrent: 4,
            periodic_sync_hours: 24,
            antivirus_enabled: false,
            antivirus_cmd: String::new(),
            auto_extract: false,
            system_action: "None".into(),
        }
    }
}

pub fn default_queues() -> Vec<SchedulerQueue> {
    vec![
        SchedulerQueue::default(),
        SchedulerQueue {
            name: "Night Queue".into(),
            start_time: "01:00".into(),
            stop_time: "07:00".into(),
            ..Default::default()
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedAction {
    Start,
    Stop,
}

/// "HH:MM" → minutes since midnight.
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// True when the wall clock moved from `prev` to `now` (minutes since midnight)
/// across `target`, including a wrap past midnight.
pub fn crossed(prev: u32, now: u32, target: u32) -> bool {
    if prev == now {
        false
    } else if prev < now {
        prev < target && target <= now
    } else {
        target > prev || target <= now
    }
}

impl SchedulerQueue {
    /// `weekday` is 0 = Monday .. 6 = Sunday. Days gate the start time only
    /// (spec §6.3: "Start download at: … / Days of week"); stop always applies.
    pub fn due(&self, prev: u32, now: u32, weekday: usize) -> Option<SchedAction> {
        let day_on = self.days.get(weekday).copied().unwrap_or(false);
        if day_on
            && self.start_enabled
            && let Some(t) = parse_hhmm(&self.start_time)
            && crossed(prev, now, t)
        {
            return Some(SchedAction::Start);
        }
        if self.stop_enabled
            && let Some(t) = parse_hhmm(&self.stop_time)
            && crossed(prev, now, t)
        {
            return Some(SchedAction::Stop);
        }
        None
    }
}

/// Rule lines `key=folder`; key is a domain (`github.com`) or a category (`Video`).
/// Domain rules win over category rules; first match wins.
pub fn resolve_auto_folder(rules: &str, url: &str, category: &str) -> Option<String> {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_ascii_lowercase()));
    let pairs: Vec<(String, String)> = rules
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();
    if let Some(host) = &host {
        for (k, v) in &pairs {
            let k = k.trim_start_matches("www.");
            if k.contains('.') && (host == k || host.ends_with(&format!(".{k}"))) {
                return Some(v.clone());
            }
        }
    }
    let cat = category.trim().to_ascii_lowercase();
    pairs
        .iter()
        .find(|(k, _)| !k.contains('.') && *k == cat)
        .map(|(_, v)| v.clone())
}

/// Program + args for a post-queue system action (Windows built-ins).
pub fn system_action_command(action: &str) -> Option<(String, Vec<String>)> {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match action.trim() {
        "Shut Down" => Some(("shutdown".into(), args(&["/s", "/t", "0"]))),
        "Hibernate" => Some(("shutdown".into(), args(&["/h"]))),
        "Sleep" => Some((
            "rundll32.exe".into(),
            args(&["powrprof.dll,SetSuspendState", "0,1,0"]),
        )),
        _ => None,
    }
}

/// Expand `{file}` / `{dir}` placeholders in a user antivirus command line.
/// Without `{file}`, the quoted file path is appended.
pub fn antivirus_command_line(template: &str, file: &str) -> String {
    let dir = std::path::Path::new(&file.replace('\\', "/"))
        .parent()
        .map(|p| p.to_string_lossy().replace('/', "\\"))
        .unwrap_or_default();
    let t = template.trim();
    if t.contains("{file}") {
        t.replace("{file}", file).replace("{dir}", &dir)
    } else {
        format!("{} \"{}\"", t.replace("{dir}", &dir), file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_time() {
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm(" 7:05 "), Some(425));
        assert_eq!(parse_hhmm("23:59"), Some(1439));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("ab"), None);
    }

    #[test]
    fn crossing_same_day_and_midnight_wrap() {
        assert!(crossed(59, 60, 60));
        assert!(!crossed(60, 61, 60));
        assert!(!crossed(10, 10, 10));
        assert!(crossed(1439, 0, 0));
        assert!(crossed(1438, 2, 1));
        assert!(!crossed(1438, 2, 600));
    }

    #[test]
    fn queue_due_respects_flags_and_days() {
        let q = SchedulerQueue {
            start_enabled: true,
            start_time: "01:00".into(),
            stop_enabled: true,
            stop_time: "07:00".into(),
            days: [true, false, true, true, true, true, true],
            ..Default::default()
        };
        assert_eq!(q.due(59, 60, 0), Some(SchedAction::Start));
        assert_eq!(q.due(59, 60, 1), None);
        assert_eq!(q.due(419, 420, 1), Some(SchedAction::Stop));
        let off = SchedulerQueue { start_enabled: false, ..q.clone() };
        assert_eq!(off.due(59, 60, 0), None);
    }

    #[test]
    fn auto_folder_rules() {
        let rules = "# comment\nVideo = D:\\Videos\ngithub.com=D:\\Code\n\nbad line";
        assert_eq!(
            resolve_auto_folder(rules, "https://www.github.com/x/y.zip", "Video").as_deref(),
            Some("D:\\Code")
        );
        assert_eq!(
            resolve_auto_folder(rules, "https://ex.com/a.mp4", "video").as_deref(),
            Some("D:\\Videos")
        );
        assert_eq!(resolve_auto_folder(rules, "https://ex.com/a.zip", "Compressed"), None);
    }

    #[test]
    fn system_actions() {
        assert_eq!(system_action_command("None"), None);
        let (p, a) = system_action_command("Shut Down").unwrap();
        assert_eq!(p, "shutdown");
        assert_eq!(a, vec!["/s", "/t", "0"]);
        assert_eq!(system_action_command("Hibernate").unwrap().1, vec!["/h"]);
        assert_eq!(system_action_command("Sleep").unwrap().0, "rundll32.exe");
    }

    #[test]
    fn antivirus_placeholders() {
        assert_eq!(
            antivirus_command_line("scan.exe --file \"{file}\" --dir {dir}", "C:\\D\\a.zip"),
            "scan.exe --file \"C:\\D\\a.zip\" --dir C:\\D"
        );
        assert_eq!(antivirus_command_line("scan.exe", "C:\\D\\a.zip"), "scan.exe \"C:\\D\\a.zip\"");
    }

    #[test]
    fn queues_json_roundtrip_with_defaults() {
        let json = serde_json::to_string(&default_queues()).unwrap();
        let back: Vec<SchedulerQueue> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, default_queues());
        let partial: Vec<SchedulerQueue> = serde_json::from_str(r#"[{"name":"X"}]"#).unwrap();
        assert_eq!(partial[0].max_concurrent, 4);
    }
}
