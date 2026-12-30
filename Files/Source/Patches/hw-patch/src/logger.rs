//! Thread-safe file logger (`hw_patch.log`) + non-blocking Named Pipe diagnostics push.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::exe_dir;

static LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();
static PIPE_NAME: OnceLock<String> = OnceLock::new();

pub fn init(pipe_name: &str) {
    let _ = PIPE_NAME.set(pipe_name.to_string());
    let _ = LOG_FILE.get_or_init(|| {
        let f = exe_dir().and_then(|dir| {
            // After a crash the player starts the game again before asking for help.
            let path = dir.join("hw_patch.log");
            let _ = std::fs::rename(&path, dir.join("hw_patch.prev.log"));
            OpenOptions::new().create(true).write(true).truncate(true).open(path).ok()
        });
        Mutex::new(f)
    });
}

pub fn log_line(tag: &str, msg: &str) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!("[{secs}][{tag}] {msg}\r\n");

    if let Some(m) = LOG_FILE.get() {
        if let Ok(mut guard) = m.lock() {
            if let Some(f) = guard.as_mut() {
                let _ = f.write_all(line.as_bytes());
                let _ = f.flush();
            }
        }
    }
}

/// Best-effort non-blocking diagnostic event push to Launcher Named Pipe.
/// Silently no-ops if the Launcher is not listening on the pipe.
pub fn push_diag_event(event_kind: &str, detail: &str) {
    log_line("diag", &format!("{event_kind}: {detail}"));
    let Some(pipe) = PIPE_NAME.get() else {
        return;
    };
    let payload = format!("{{\"event\":\"{event_kind}\",\"detail\":\"{}\"}}\n", escape_json(detail));
    if let Ok(mut f) = OpenOptions::new().write(true).open(pipe) {
        let _ = f.write_all(payload.as_bytes());
        let _ = f.flush();
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}
