//! The official notices of the game from its public news feed on Steam. Nothing about the player is sent.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

const PAGE: &str = "https://store.steampowered.com/news/app/3279780/";
const FEED: PCWSTR = w!("/feeds/news/app/3279780/?l=schinese");
const CACHE_FILE: &str = "steam_news.xml";
/// The feed has about 0.1 MB.
const MAX_BYTES: usize = 4 << 20;
const STEP_TIMEOUT_MS: i32 = 5000;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(12);
const FRESH: Duration = Duration::from_secs(30 * 60);
const RETRY: Duration = Duration::from_secs(60);

/// When to ask Steam again.
#[derive(Default)]
pub struct News(Mutex<Option<Instant>>);

impl News {
    /// The feed as Steam wrote it. Without a connection it is the last one, or nothing.
    pub fn read(&self, data_dir: &Path) -> Option<String> {
        let mut next = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let cache = data_dir.join(CACHE_FILE);
        if next.is_none_or(|time| Instant::now() >= time) {
            let fetched = fetch();
            *next = Some(Instant::now() + if fetched.is_ok() { FRESH } else { RETRY });
            match fetched {
                Ok(feed) => {
                    if let Err(e) = std::fs::write(&cache, &feed) {
                        tracing::warn!("news: not kept: {e}");
                    }
                    return Some(feed);
                }
                Err(e) => tracing::info!("news: {e:#}"),
            }
        }
        std::fs::read_to_string(cache).ok().filter(|feed| is_whole(feed))
    }
}

/// A login page of a hotel network and half a file are no feed.
fn is_whole(feed: &str) -> bool {
    feed.contains("<rss") && feed.trim_end().ends_with("</rss>")
}

/// The page of a notice, or of all. Only numbers get in, so nothing else can ever be opened.
pub fn address(id: Option<&str>) -> Result<String> {
    let Some(id) = id else { return Ok(PAGE.into()) };
    ensure!(!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()), "没有这条公告");
    Ok(format!("{PAGE}view/{id}"))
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

fn fetch() -> Result<String> {
    let start = Instant::now();
    let mut body = Vec::new();
    // SAFETY: all strings are constants, each handle lives longer than those made from it, and `body` has room for `size`.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("HorizonWalkerPS"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let t = STEP_TIMEOUT_MS;
        WinHttpSetTimeouts(session.0, t, t, t, t)?;
        let host =
            Handle::new(WinHttpConnect(session.0, w!("store.steampowered.com"), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            host.0,
            w!("GET"),
            FEED,
            PCWSTR::null(),
            PCWSTR::null(),
            null_mut(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, null_mut())?;
        let (mut status, mut size) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut size,
            null_mut(),
        )?;
        ensure!(status == 200, "Steam answered {status}");
        loop {
            let mut size = 0;
            WinHttpQueryDataAvailable(request.0, &mut size)?;
            if size == 0 {
                break;
            }
            ensure!(body.len() + size as usize <= MAX_BYTES, "the feed is too large");
            ensure!(start.elapsed() < TOTAL_TIMEOUT, "Steam is too slow");
            let old = body.len();
            body.resize(old + size as usize, 0);
            let mut read = 0;
            WinHttpReadData(request.0, body[old..].as_mut_ptr().cast(), size, &mut read)?;
            body.truncate(old + read as usize);
        }
    }
    let feed = String::from_utf8(body).context("the feed is not UTF-8")?;
    ensure!(is_whole(&feed), "the answer is not a feed");
    Ok(feed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_of_the_game_can_be_opened() {
        assert_eq!(address(None).unwrap(), PAGE);
        assert_eq!(address(Some("726931999235770325")).unwrap(), format!("{PAGE}view/726931999235770325"));
        for bad in ["", "../1", "1&x", "1 calc", "https://example.com", "123456789012345678901"] {
            assert!(address(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn without_a_connection_the_last_feed_is_shown() {
        let dir = std::env::temp_dir().join(format!("hw_news_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let news = News(Mutex::new(Some(Instant::now() + RETRY)));
        assert_eq!(news.read(&dir), None);
        std::fs::write(dir.join(CACHE_FILE), "<rss><chan").unwrap();
        assert_eq!(news.read(&dir), None);
        std::fs::write(dir.join(CACHE_FILE), "<rss></rss>\n").unwrap();
        assert_eq!(news.read(&dir).as_deref(), Some("<rss></rss>\n"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
