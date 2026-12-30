//! Local-only diagnostics. Both file formats use the same privacy rules.
mod privacy;

use privacy::Privacy;
use std::fmt::Write;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use windows::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::api::LauncherState;
use crate::{checks, config, mods, process};

/// The start of a log names the graphics card, the end is where it went wrong.
const LOG_START: usize = 20_000;
const LOG_END: usize = 400_000;
const MAX_NOTE: usize = 2000;
/// The folder of the game below those of Windows for logs and for crashes.
const GAME_DATA: &str = r"GentleManiac\HorizonWalker";

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Wish {
    /// What happened, in the words of the player.
    note: String,
    /// Extended excerpts, compressed. Keep the old field name for existing clients.
    is_full: bool,
}

/// Read bounded windows from a snapshot of the length, never the whole growing log.
/// Discard both cut lines so that a value cannot appear without the label that identifies it.
fn excerpt(mut file: File, start: usize, end: usize) -> Result<String> {
    let size = file.metadata()?.len();
    let read = |file: &mut File, limit: u64| -> Result<String> {
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        ensure!(!bytes.contains(&0), "跳过非文本日志");
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    if size <= (start + end) as u64 {
        return read(&mut file, size);
    }
    let head = read(&mut file, start as u64)?;
    let head = head.rsplit_once('\n').map_or("", |(prefix, _)| prefix);
    file.seek(SeekFrom::Start(size - end as u64))?;
    let tail = read(&mut file, end as u64)?;
    let tail = tail.split_once('\n').map_or("", |(_, suffix)| suffix);
    Ok(format!("{head}\r\n…… 日志过长，已省略部分内容 ……\r\n{tail}"))
}

fn read_log(path: &Path, start: usize, end: usize) -> Result<String> {
    let _pins = process::location::pin(path.parent().context("没有日志目录")?)?;
    let file = process::location::plain_file(path)?.context("没有这份日志")?;
    excerpt(file, start, end)
}

fn privacy(ls: &LauncherState) -> Privacy {
    let nickname = hw_core::storage::backup::read_info(ls.server_state.store.db_path(), hw_server::DEFAULT_ACCOUNT)
        .ok()
        .flatten()
        .map(|s| s.nickname)
        .unwrap_or_default();
    Privacy::new(nickname)
}

pub(crate) fn recent(ls: &LauncherState, limit: usize) -> Result<Vec<String>> {
    let tail = read_log(&ls.log_dir().join("launcher.log"), 0, LOG_END)?;
    let cleaned = privacy(ls).clean(&tail);
    let mut lines: Vec<_> = cleaned.lines().rev().take(limit).map(str::to_owned).collect();
    lines.reverse();
    Ok(lines)
}

/// The newest folder the game has left after a crash. Some of them are empty.
fn last_crash(all: &Path) -> Option<PathBuf> {
    let _pins = process::location::pin(all).ok()?;
    let folders =
        fs::read_dir(all).ok()?.flatten().filter(|f| f.file_type().is_ok_and(|t| t.is_dir())).map(|f| f.path());
    let is_filled = |f: &PathBuf| fs::read_dir(f).is_ok_and(|mut files| files.next().is_some());
    folders.filter(is_filled).max_by_key(|f| f.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH))
}

fn computer() -> String {
    let machine = |path, name| config::registry_text(config::Root::Machine, path, name).unwrap_or_else(|| "？".into());
    let windows = |name| machine(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", name);
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the size is set, and the call writes nothing beyond it.
    let is_known = unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok();
    let gb = |bytes: u64| if is_known { format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64) } else { "？".into() };
    format!(
        "Windows：{} {}（内部版本 {}）\r\n处理器：{}\r\n内存：{}，可用 {}\r\nWebView2：{}\r\n",
        windows("EditionID"),
        windows("DisplayVersion"),
        windows("CurrentBuildNumber"),
        machine(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").trim(),
        gb(memory.ullTotalPhys),
        gb(memory.ullAvailPhys),
        wry::webview_version().unwrap_or_else(|e| format!("？（{e}）")),
    )
}

fn describe(ls: &LauncherState, wish: &Wish, crash: Option<&Path>) -> Result<String> {
    let cfg = ls.config();
    let privacy = privacy(ls);
    let mut text = format!("{} build {}\r\n", hw_server::server_banner(), env!("HW_BUILD"));
    write!(text, "资源版本 {}\r\n", hw_server::RESOURCE_VERSION)?;
    let note: String = wish.note.trim().chars().take(MAX_NOTE).collect();
    write!(
        text,
        "\r\n== 发生了什么 ==\r\n{}\r\n",
        if note.is_empty() { "（没有写）".into() } else { privacy.clean(&note) }
    )?;
    write!(text, "\r\n== 电脑 ==\r\n{}", privacy.clean(&computer()))?;
    write!(text, "\r\n== 检查结果 ==\r\n")?;
    for c in checks::run(ls) {
        write!(text, "[{:?}] {}：{}\r\n", c.level, c.title, privacy.clean(&c.text))?;
    }
    let mut settings = serde_json::to_value(&cfg)?;
    settings["game_dir"] = "〔已隐藏〕".into();
    write!(text, "\r\n== 设置 ==\r\n{}\r\n", serde_json::to_string_pretty(&settings)?)?;
    let mods = privacy.clean(&serde_json::to_string_pretty(&mods::list(ls).diagnostics())?);
    write!(text, "\r\n== 打开的 Mod ==\r\n{mods}\r\n")?;
    let hwmi_diag = privacy.clean(&serde_json::to_string_pretty(&crate::hwmi::diagnostics(
        &ls.home,
        &cfg,
        ls.safe.is_some(),
    ))?);
    write!(text, "\r\n== HWMI ==\r\n{hwmi_diag}\r\n")?;

    let mut logs = vec![ls.log_dir().join("launcher.log"), ls.log_dir().join("launcher.prev.log")];
    if let Ok(dir) = process::game_dir(&cfg) {
        logs.extend(process::PATCH_LOGS.map(|name| dir.join(name)));
        if cfg.bepinex_enabled {
            logs.push(dir.join(r"BepInEx\LogOutput.log"));
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let dir = Path::new(&home).join(r"AppData\LocalLow").join(GAME_DATA);
        logs.extend(["Player.log", "Player-prev.log"].map(|name| dir.join(name)));
    }
    let end = if wish.is_full { 1024 * 1024 } else { LOG_END };
    let log = |file: &Path| match read_log(file, LOG_START, end) {
        Ok(raw) => privacy.clean(&raw),
        Err(e) => format!("（读取不到：{}）", privacy.clean(&format!("{e:#}"))),
    };
    for file in logs {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        write!(text, "\r\n== {name} ==\r\n{}\r\n", log(&file))?;
    }
    let crash = crash.map_or_else(|| "没有".to_owned(), |dir| log(&dir.join("Player.log")));
    write!(text, "\r\n== 最近一次闪退 ==\r\n{crash}\r\n")?;
    Ok(text)
}

/// Both formats contain only filtered text. Never write unfiltered data to a staging file.
fn publish(dir: &Path, name: &str, text: &str, zipped: bool) -> Result<PathBuf> {
    let _pins = process::location::pin(dir)?;
    let bytes;
    let (extension, content) = if zipped {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("错误日志.txt", SimpleFileOptions::default())?;
        zip.write_all(text.as_bytes())?;
        bytes = zip.finish()?.into_inner();
        ("zip", bytes.as_slice())
    } else {
        ("txt", text.as_bytes())
    };
    for n in 0..100 {
        let suffix = if n == 0 { String::new() } else { format!("_{n}") };
        let path = dir.join(format!("{name}{suffix}.{extension}"));
        if !path.try_exists()? {
            config::write_new_atomic(&path, content)?;
            return Ok(path);
        }
    }
    anyhow::bail!("同名报告过多，请稍后重试")
}

pub fn write(ls: &LauncherState, wish: &Wish) -> Result<PathBuf> {
    let crash = last_crash(&std::env::temp_dir().join(GAME_DATA).join("Crashes"));
    let text = describe(ls, wish, crash.as_deref())?;
    // SAFETY: it only returns a value.
    let t = unsafe { GetLocalTime() };
    let day = format!("{}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay);
    let name = format!("错误日志_{day}_{:02}{:02}{:02}", t.wHour, t.wMinute, t.wSecond);
    publish(&ls.log_dir(), &name, &text, wish.is_full)
        .map_err(process::preflight::explain)
        .context("错误日志没有写成，旧报告已保留。请检查日志目录的权限和剩余空间后重试")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_second_exports_do_not_overwrite() {
        let dir = std::env::temp_dir().join(format!("hw_reports_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for zipped in [false, true] {
            let first = publish(&dir, "report", "before", zipped).unwrap();
            let old = fs::read(&first).unwrap();
            let second = publish(&dir, "report", "after", zipped).unwrap();
            assert_ne!(first, second);
            assert_eq!(fs::read(&first).unwrap(), old);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_long_log_excludes_both_partial_lines() {
        let path = std::env::temp_dir().join(format!("hw_excerpt_{}.log", std::process::id()));
        let content = "start\nuntrusted".to_owned() + &"a".repeat(1024) + "secret\nend";
        File::create_new(&path).unwrap().write_all(content.as_bytes()).unwrap();
        let short = excerpt(File::open(&path).unwrap(), 12, 10).unwrap();
        assert!(short.starts_with("start") && short.ends_with("end") && short.contains("省略"));
        assert!(!short.contains("untrus") && !short.contains("secret"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_empty_crash_folder_does_not_hide_the_one_before() {
        let dir = std::env::temp_dir().join(format!("hw_crash_{}", std::process::id()));
        fs::create_dir_all(dir.join("Crash_1")).unwrap();
        fs::write(dir.join(r"Crash_1\Player.log"), "x").unwrap();
        fs::create_dir_all(dir.join("Crash_2")).unwrap();
        assert_eq!(last_crash(&dir), Some(dir.join("Crash_1")));
        assert_eq!(last_crash(&dir.join("nothing")), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
