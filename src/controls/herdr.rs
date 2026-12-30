//! Optional Herdr (`herdr-app` / `hc`) Quick Controls integration: detects a
//! local installation, polls live terminal/agent status via `hc ls --json`
//! without showing a console window, and opens/focuses `herdr-app`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HerdrStatus {
    pub live: usize,
    pub working: usize,
    pub blocked: usize,
    pub error: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdrTerminal {
    pub address: String,
    pub title: String,
    /// One of `"working"`, `"blocked"`, `"done"`, `"error"`, `"idle"`, or `""`.
    pub state: String,
    pub msg: String,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|p| p.is_file())
}

fn local_programs(sub: &str) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let p = PathBuf::from(base).join("Programs").join(sub);
    p.is_file().then_some(p)
}

pub fn find_app() -> Option<PathBuf> {
    local_programs(r"herdr-app\herdr-app.exe").or_else(|| find_in_path("herdr-app.exe"))
}

pub fn find_hc() -> Option<PathBuf> {
    local_programs(r"herdr-core\hc.exe")
        .or_else(|| local_programs(r"Herdr\bin\hc.exe"))
        .or_else(|| find_in_path("hc.exe"))
}

pub fn available() -> bool {
    find_app().is_some() || find_hc().is_some()
}

pub fn open() {
    if let Some(app) = find_app() {
        super::system::open(&app.to_string_lossy());
    } else if find_hc().is_some() {
        super::system::open("herdr-app.exe");
    }
}

fn state_rank(state: &str) -> u8 {
    match state {
        "blocked" => 0,
        "error" => 1,
        "working" => 2,
        "done" => 3,
        _ => 4,
    }
}

fn non_empty<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn basename(s: &str) -> &str {
    Path::new(s).file_name().and_then(|n| n.to_str()).unwrap_or(s)
}

/// Parses `hc ls --json` output into aggregate counts and live terminals sorted
/// by attention priority (`blocked`, `error`, `working`, `done`, others).
pub fn parse_ls(json: &str) -> Option<(HerdrStatus, Vec<HerdrTerminal>)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let arr = v.get("terminals")?.as_array()?;
    let mut status = HerdrStatus::default();
    let mut terms = Vec::new();
    for term in arr {
        if term.get("state").and_then(serde_json::Value::as_str) == Some("finished") {
            continue;
        }
        let st = term.get("status").filter(|s| s.is_object());
        let state = st.and_then(|s| non_empty(s, "state")).unwrap_or("");
        let msg = st.and_then(|s| non_empty(s, "msg")).unwrap_or("");
        status.live += 1;
        match state {
            "working" => status.working += 1,
            "blocked" => status.blocked += 1,
            "error" => status.error += 1,
            _ => {}
        }
        let address = non_empty(term, "address").unwrap_or("").to_string();
        let title = non_empty(term, "where")
            .or_else(|| non_empty(term, "title"))
            .or_else(|| non_empty(term, "agent").map(basename))
            .unwrap_or(&address)
            .to_string();
        terms.push(HerdrTerminal {
            address,
            title,
            state: state.to_string(),
            msg: msg.to_string(),
        });
    }
    terms.sort_by_key(|t| state_rank(&t.state));
    Some((status, terms))
}

/// Polls Herdr status when installed. Returns `None` when neither `herdr-app`
/// nor `hc` is found on this PC so the tile stays hidden.
pub fn poll() -> Option<(HerdrStatus, Vec<HerdrTerminal>)> {
    if !available() {
        return None;
    }
    let Some(hc) = find_hc() else {
        return Some((HerdrStatus::default(), Vec::new()));
    };
    let out = Command::new(hc)
        .args(["ls", "--json"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            Some(parse_ls(&text).unwrap_or_default())
        }
        _ => Some((HerdrStatus::default(), Vec::new())),
    }
}

pub fn tile_label(st: &HerdrStatus) -> (String, Option<String>) {
    let suffix = if st.working > 0 && st.blocked > 0 {
        Some(format!(" \u{00B7} {}/{}!", st.working, st.blocked))
    } else if st.blocked > 0 {
        Some(format!(" \u{00B7} {}!", st.blocked))
    } else if st.working > 0 {
        Some(format!(" \u{00B7} {}", st.working))
    } else if st.live > 0 {
        Some(format!(" \u{00B7} {}", st.live))
    } else {
        None
    };
    ("Herdr".to_string(), suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ls_handles_empty_and_invalid_json() {
        assert_eq!(parse_ls("not json"), None);
        assert_eq!(parse_ls("{}"), None);
        assert_eq!(parse_ls(r#"{"hidden_finished":2,"terminals":[]}"#), Some((HerdrStatus::default(), vec![])));
    }

    #[test]
    fn parse_ls_counts_live_terminals_and_sorts_by_priority() {
        let sample = r#"{
            "hidden_finished": 1,
            "terminals": [
                {"address": "t1", "state": "finished", "where": "old / 1", "status": {"state": "error"}},
                {"address": "t2", "state": "live", "where": "idle-tab", "status": {"state": "idle"}},
                {"address": "t3", "state": "live", "title": "build", "status": {"state": "working", "msg": "cargo test"}},
                {"address": "t4", "state": "live", "agent": "C:\\bin\\claude.exe", "status": {"state": "blocked", "msg": "Need approval"}},
                {"address": "t5", "state": "live", "status": {"state": "error", "msg": "Failed"}}
            ]
        }"#;
        let (st, terms) = parse_ls(sample).expect("parsed");
        assert_eq!(st, HerdrStatus { live: 4, working: 1, blocked: 1, error: 1 });
        let ids: Vec<&str> = terms.iter().map(|t| t.address.as_str()).collect();
        assert_eq!(ids, ["t4", "t5", "t3", "t2"]);
        assert_eq!(terms[0].title, "claude.exe");
        assert_eq!(terms[0].msg, "Need approval");
        assert_eq!(terms[2].title, "build");
        assert_eq!(terms[3].title, "idle-tab");
    }

    #[test]
    fn tile_label_shows_compact_counts() {
        assert_eq!(tile_label(&HerdrStatus::default()), ("Herdr".into(), None));
        assert_eq!(tile_label(&HerdrStatus { live: 3, ..Default::default() }), ("Herdr".into(), Some(" \u{00B7} 3".into())));
        assert_eq!(tile_label(&HerdrStatus { live: 3, working: 2, ..Default::default() }), ("Herdr".into(), Some(" \u{00B7} 2".into())));
        assert_eq!(tile_label(&HerdrStatus { live: 3, blocked: 1, ..Default::default() }), ("Herdr".into(), Some(" \u{00B7} 1!".into())));
        assert_eq!(
            tile_label(&HerdrStatus { live: 4, working: 2, blocked: 1, error: 0 }),
            ("Herdr".into(), Some(" \u{00B7} 2/1!".into()))
        );
    }
}
