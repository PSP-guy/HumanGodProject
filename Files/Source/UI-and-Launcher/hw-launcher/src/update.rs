//! Checks GitHub Releases for newer versions of HorizonWalkerPS via Windows WinHTTP.
//! Sends no user, save, or machine identifiers—only an anonymous public GET to GitHub's Releases API.

use std::cmp::Ordering;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use hw_core::storage::now_ms;
use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

pub const REPO_URL: &str = "https://github.com/PSP-guy/HumanGodProject";
pub const RELEASES_URL: &str = "https://github.com/PSP-guy/HumanGodProject/releases";
pub const LATEST_RELEASE_URL: &str = "https://github.com/PSP-guy/HumanGodProject/releases/latest";

const API_HOST: PCWSTR = w!("api.github.com");
const API_PATH: PCWSTR = w!("/repos/PSP-guy/HumanGodProject/releases/latest");
const RELEASES_PREFIX: &str = "https://github.com/PSP-guy/HumanGodProject/releases/";
const MAX_BYTES: usize = 512 << 10;
const MAX_NOTES_CHARS: usize = 1200;
const STEP_TIMEOUT_MS: i32 = 5000;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(10);
const FRESH: Duration = Duration::from_secs(30 * 60);
const RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    UpToDate,
    UpdateAvailable,
    Offline,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub state: UpdateState,
    pub current: String,
    pub latest: Option<String>,
    pub title: Option<String>,
    pub published_at: Option<String>,
    pub notes: Option<String>,
    pub url: String,
    pub message: String,
    pub checked_ms: i64,
}

#[derive(Default)]
pub struct UpdateChecker(Mutex<Option<(Instant, UpdateInfo)>>);

impl UpdateChecker {
    /// Returns cached update status or queries GitHub when empty/expired/forced.
    /// Never makes any network request when `offline` is true.
    pub fn check(&self, offline: bool, force: bool) -> UpdateInfo {
        let current = env!("CARGO_PKG_VERSION");
        if offline {
            return offline_info(current);
        }
        {
            let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if !force {
                if let Some((until, info)) = guard.as_ref() {
                    if Instant::now() < *until {
                        return info.clone();
                    }
                }
            }
        }
        let info = match fetch_latest_json().and_then(|raw| parse_release_json(&raw, current)) {
            Ok(info) => info,
            Err(err) => {
                tracing::info!("update check: {err:#}");
                error_info(current, format!("{err:#}"))
            }
        };
        let ttl = if matches!(info.state, UpdateState::Error) { RETRY } else { FRESH };
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some((Instant::now() + ttl, info.clone()));
        info
    }

    /// Returns a strictly whitelisted external project URL for the given target.
    pub fn project_url(&self, target: Option<&str>) -> Result<String> {
        match target.unwrap_or("repo") {
            "repo" => Ok(REPO_URL.into()),
            "releases" => Ok(RELEASES_URL.into()),
            "latest" => {
                let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((_, info)) = guard.as_ref() {
                    if is_trusted_release_url(&info.url) {
                        return Ok(info.url.clone());
                    }
                }
                Ok(LATEST_RELEASE_URL.into())
            }
            other => bail!("未知的项目链接目标：{other}"),
        }
    }
}

fn offline_info(current: &str) -> UpdateInfo {
    UpdateInfo {
        state: UpdateState::Offline,
        current: normalize_display_version(current),
        latest: None,
        title: None,
        published_at: None,
        notes: None,
        url: RELEASES_URL.into(),
        message: "离线模式已停用在线更新检查".into(),
        checked_ms: now_ms(),
    }
}

fn error_info(current: &str, message: String) -> UpdateInfo {
    UpdateInfo {
        state: UpdateState::Error,
        current: normalize_display_version(current),
        latest: None,
        title: None,
        published_at: None,
        notes: None,
        url: RELEASES_URL.into(),
        message,
        checked_ms: now_ms(),
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn normalize_display_version(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_string()
}

fn is_trusted_release_url(url: &str) -> bool {
    url == REPO_URL
        || url == RELEASES_URL
        || url == LATEST_RELEASE_URL
        || (url.starts_with(RELEASES_PREFIX)
            && !url.contains([' ', '\r', '\n', '\t', '"', '\'', '<', '>']))
}

/// Parses a version string like `v0.1.2`, `0.1.3-beta.1`, or `1.0` into `(numeric_parts, prerelease)`.
#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    nums: Vec<u64>,
    pre: Option<String>,
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_ascii_lowercase())),
        _ => (without_build, None),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    (!nums.is_empty()).then_some(ParsedVersion { nums, pre })
}

/// Compares two semantic-ish versions numerically (`v0.10.0 > v0.2.0`; stable `0.1.3 > 0.1.3-beta.1`).
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let va = parse_version(a)?;
    let vb = parse_version(b)?;
    let len = va.nums.len().max(vb.nums.len());
    for i in 0..len {
        let na = va.nums.get(i).copied().unwrap_or(0);
        let nb = vb.nums.get(i).copied().unwrap_or(0);
        match na.cmp(&nb) {
            Ordering::Equal => continue,
            ord => return Some(ord),
        }
    }
    Some(match (&va.pre, &vb.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => pa.cmp(pb),
    })
}

fn truncate_notes(raw: &str) -> Option<String> {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return None;
    }
    let count = cleaned.chars().count();
    if count <= MAX_NOTES_CHARS {
        return Some(cleaned.to_string());
    }
    let mut cut: String = cleaned.chars().take(MAX_NOTES_CHARS).collect();
    cut.push_str("\n…（完整更新日志请前往 GitHub 发布页查看）");
    Some(cut)
}

pub fn parse_release_json(raw: &str, current: &str) -> Result<UpdateInfo> {
    let release: GithubRelease =
        serde_json::from_str(raw).context("GitHub 返回的数据格式无法解析，请稍后再试")?;
    ensure!(!release.draft && !release.prerelease, "GitHub 最新条目不是正式发布版");
    let latest = normalize_display_version(&release.tag_name);
    let current_clean = normalize_display_version(current);
    let cmp = compare_versions(&latest, &current_clean)
        .with_context(|| format!("无法比较版本号（本地 {current_clean}，远端 {latest}）"))?;
    let url = release
        .html_url
        .as_deref()
        .filter(|u| is_trusted_release_url(u))
        .unwrap_or(LATEST_RELEASE_URL)
        .to_string();
    let title = release.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let published_at = release
        .published_at
        .as_deref()
        .and_then(|s| s.get(..10))
        .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-')
        .map(str::to_string);
    let notes = release.body.as_deref().and_then(truncate_notes);
    let (state, message) = if cmp == Ordering::Greater {
        (
            UpdateState::UpdateAvailable,
            format!("发现新版本 v{latest}（当前 v{current_clean}）"),
        )
    } else {
        (
            UpdateState::UpToDate,
            format!("当前已是最新版本（v{current_clean}，GitHub 最新版 v{latest}）"),
        )
    };
    Ok(UpdateInfo {
        state,
        current: current_clean,
        latest: Some(latest),
        title,
        published_at,
        notes,
        url,
        message,
        checked_ms: now_ms(),
    })
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        ensure!(!raw.is_null(), "{}", windows::core::Error::from_thread());
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open and closed only here.
        unsafe { WinHttpCloseHandle(self.0).ok() };
    }
}

fn fetch_latest_json() -> Result<String> {
    let start = Instant::now();
    let mut body = Vec::new();
    let user_agent = HSTRING::from(format!("HorizonWalkerPS/{}", env!("CARGO_PKG_VERSION")));
    let headers: Vec<u16> = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
        .encode_utf16()
        .collect();
    // SAFETY: all handles follow WinHTTP parent-child lifetime order and buffers outlive the calls.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &user_agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .context("无法初始化网络连接")?;
        let t = STEP_TIMEOUT_MS;
        WinHttpSetTimeouts(session.0, t, t, t, t).context("无法设置网络超时")?;
        let host = Handle::new(WinHttpConnect(session.0, API_HOST, INTERNET_DEFAULT_HTTPS_PORT, 0))
            .context("连接 GitHub 失败，请检查网络或代理设置")?;
        let request = Handle::new(WinHttpOpenRequest(
            host.0,
            w!("GET"),
            API_PATH,
            PCWSTR::null(),
            PCWSTR::null(),
            null_mut(),
            WINHTTP_FLAG_SECURE,
        ))
        .context("无法建立 GitHub 更新请求")?;
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .context("连接 GitHub 失败，请检查网络或代理设置，也可直接打开 GitHub 发布页查看")?;
        WinHttpReceiveResponse(request.0, null_mut())
            .context("等待 GitHub 响应超时或连接中断，请稍后再试")?;

        let (mut status, mut size) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut size,
            null_mut(),
        )
        .context("无法读取 GitHub 响应状态")?;
        match status {
            200 => {}
            403 | 429 => bail!("GitHub 查询次数暂时受限，请稍后再试，或直接打开 GitHub 发布页查看"),
            404 => bail!("GitHub 上还没有公开发布的版本"),
            other => bail!("GitHub 返回异常状态码（HTTP {other}），请稍后再试"),
        }

        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut avail)?;
            if avail == 0 {
                break;
            }
            ensure!(body.len() + avail as usize <= MAX_BYTES, "GitHub 响应过大，已放弃解析");
            ensure!(start.elapsed() < TOTAL_TIMEOUT, "连接 GitHub 超时，请稍后再试");
            let old = body.len();
            body.resize(old + avail as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(request.0, body[old..].as_mut_ptr().cast(), avail, &mut read)?;
            body.truncate(old + read as usize);
        }
    }
    String::from_utf8(body).context("GitHub 响应不是有效的 UTF-8 文本")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically_and_handles_prefixes_and_prereleases() {
        assert_eq!(compare_versions("v0.1.2", "0.1.2"), Some(Ordering::Equal));
        assert_eq!(compare_versions("v0.1.3", "0.1.2"), Some(Ordering::Greater));
        assert_eq!(compare_versions("v0.10.0", "0.2.0"), Some(Ordering::Greater));
        assert_eq!(compare_versions("v0.1.1", "0.1.2"), Some(Ordering::Less));
        assert_eq!(compare_versions("1.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("0.1.3", "0.1.3-beta.1"), Some(Ordering::Greater));
        assert_eq!(compare_versions("0.1.3-beta.1", "0.1.3"), Some(Ordering::Less));
        assert_eq!(compare_versions("bad", "0.1.2"), None);
        assert_eq!(compare_versions("", "0.1.2"), None);
    }

    #[test]
    fn parses_github_release_detects_newer_and_sanitizes_untrusted_url() {
        let newer_json = r###"{
            "tag_name": "v0.1.3",
            "name": "v0.1.3 - 新版",
            "html_url": "https://github.com/PSP-guy/HumanGodProject/releases/tag/v0.1.3",
            "published_at": "2026-12-31T08:00:00Z",
            "body": "## 更新\n- 修复问题",
            "draft": false,
            "prerelease": false
        }"###;
        let info = parse_release_json(newer_json, "0.1.2").unwrap();
        assert_eq!(info.state, UpdateState::UpdateAvailable);
        assert_eq!(info.latest.as_deref(), Some("0.1.3"));
        assert_eq!(info.published_at.as_deref(), Some("2026-12-31"));
        assert_eq!(info.url, "https://github.com/PSP-guy/HumanGodProject/releases/tag/v0.1.3");
        assert!(info.notes.as_deref().unwrap().contains("修复问题"));

        let same = parse_release_json(newer_json, "0.1.3").unwrap();
        assert_eq!(same.state, UpdateState::UpToDate);

        // Untrusted URL in API payload must fall back to hardcoded latest releases URL.
        let spoofed = r#"{
            "tag_name": "v9.9.9",
            "html_url": "https://evil.example/malware.exe",
            "draft": false,
            "prerelease": false
        }"#;
        let safe = parse_release_json(spoofed, "0.1.2").unwrap();
        assert_eq!(safe.url, LATEST_RELEASE_URL);

        // Draft/prerelease entries are rejected.
        let draft = r#"{"tag_name":"v9.9.9","draft":true,"prerelease":false}"#;
        assert!(parse_release_json(draft, "0.1.2").is_err());
    }

    #[test]
    fn offline_mode_never_fetches_and_project_url_is_whitelisted() {
        let checker = UpdateChecker::default();
        let off = checker.check(true, true);
        assert_eq!(off.state, UpdateState::Offline);
        assert_eq!(checker.project_url(None).unwrap(), REPO_URL);
        assert_eq!(checker.project_url(Some("repo")).unwrap(), REPO_URL);
        assert_eq!(checker.project_url(Some("releases")).unwrap(), RELEASES_URL);
        assert_eq!(checker.project_url(Some("latest")).unwrap(), LATEST_RELEASE_URL);
        assert!(checker.project_url(Some("https://evil.example")).is_err());
        assert!(checker.project_url(Some("qq")).is_err());
    }

    #[test]
    fn truncates_overlong_release_notes_on_utf8_boundaries() {
        let long = "更新内容".repeat(500);
        let cut = truncate_notes(&long).unwrap();
        assert!(cut.contains("完整更新日志请前往 GitHub 发布页查看"));
        assert!(cut.chars().count() < long.chars().count());
    }
}
