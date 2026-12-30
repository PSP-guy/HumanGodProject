//! The resource catalog the client downloads: a copy of the one in the game folder.
//!
//! A mod or fix may have replaced a resource file. The client then refuses it because the checksum in
//! the catalog no longer matches, so the check is switched off for exactly those files.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use anyhow::{Context, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use serde::Deserialize;

const AA_DIR: &str = "HorizonWalker_Data/StreamingAssets/aa";
const HASH_KEY: &[u8] = b"\"m_BuildResultHash\":\"";
const EXTRA_KEY: &[u8] = b"\"m_ExtraDataString\":\"";

#[derive(Debug)]
pub struct Catalog {
    /// The client downloads the catalog again whenever this text changes.
    pub hash: String,
    pub json: Vec<u8>,
    pub replaced_files: Vec<String>,
}

#[derive(Deserialize)]
struct BundleInfo {
    #[serde(rename = "m_Hash")]
    hash: String,
    #[serde(rename = "m_Crc")]
    crc: u32,
    #[serde(rename = "m_BundleSize")]
    size: u64,
}

pub fn load(game_dir: &Path) -> Result<Catalog> {
    let aa = game_dir.join(AA_DIR);
    let path = aa.join("catalog.json");
    let json = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    // A file that cannot be inspected counts as original.
    let size_on_disk = |hash: &str| Some(std::fs::metadata(aa.join(format!("Windows/{hash}.bundle"))).ok()?.len());
    build(json, size_on_disk).with_context(|| format!("unexpected content in {}", path.display()))
}

fn build(mut json: Vec<u8>, size_on_disk: impl Fn(&str) -> Option<u64>) -> Result<Catalog> {
    let original = String::from_utf8(string_value(&json, HASH_KEY)?.1.to_vec())?;
    let (start, encoded) = string_value(&json, EXTRA_KEY)?;
    let len = encoded.len();
    let mut extra = BASE64_STANDARD.decode(encoded)?;

    let mut replaced_files = Vec::new();
    let mut hasher = DefaultHasher::new();
    let marker: Vec<u8> = "{\"m_Hash\":\"".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut pos = 0;
    while let Some(found) = find(&extra[pos..], &marker) {
        let begin = pos + found;
        let units = extra[begin..].as_chunks().0.iter().map(|c| u16::from_le_bytes(*c));
        let text: String = char::decode_utf16(units.take_while(|u| *u != u16::from(b'}'))).flatten().collect();
        pos = begin + marker.len();
        let info: BundleInfo = serde_json::from_str(&format!("{text}}}")).context("bundle entry")?;
        let Some(size) = size_on_disk(&info.hash).filter(|s| *s != info.size) else { continue };
        // Same length, so nothing else in the binary data moves: "123" becomes "  0".
        let digits = info.crc.to_string();
        let at = text.find("\"m_Crc\":").context("m_Crc")? + "\"m_Crc\":".len();
        for (i, c) in format!("{:>1$}", 0, digits.len()).bytes().enumerate() {
            extra[begin + (at + i) * 2] = c;
        }
        (&info.hash, size).hash(&mut hasher);
        replaced_files.push(info.hash);
    }
    if replaced_files.is_empty() {
        return Ok(Catalog { hash: original, json, replaced_files });
    }
    json[start..start + len].copy_from_slice(BASE64_STANDARD.encode(&extra).as_bytes());
    let head = original.get(..16).context("m_BuildResultHash is too short")?;
    Ok(Catalog { hash: format!("{head}{:016x}", hasher.finish()), json, replaced_files })
}

/// Position and content of the string that follows `key`.
fn string_value<'a>(json: &'a [u8], key: &[u8]) -> Result<(usize, &'a [u8])> {
    let name = || String::from_utf8_lossy(key).into_owned();
    let start = find(json, key).with_context(name)? + key.len();
    let len = json[start..].iter().position(|b| *b == b'"').with_context(name)?;
    Ok((start, &json[start..start + len]))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "09ca2a776e8aee0fe550a215e29fa878";

    fn sample() -> Vec<u8> {
        // An odd number of leading bytes: entries in the real file are not aligned either.
        let mut extra = vec![7u8];
        for (hash, crc) in [("aa", 1003395354u32), ("bb", 42)] {
            let entry = format!("{{\"m_Hash\":\"{hash}\",\"m_Crc\":{crc},\"m_BundleSize\":100}}");
            extra.extend(entry.encode_utf16().flat_map(u16::to_le_bytes));
            extra.push(9);
        }
        let extra = BASE64_STANDARD.encode(extra);
        format!("{{\"m_BuildResultHash\":\"{HASH}\",\"m_ExtraDataString\":\"{extra}\",\"x\":1}}").into_bytes()
    }

    fn crcs(json: &[u8]) -> Vec<u32> {
        let extra = BASE64_STANDARD.decode(string_value(json, EXTRA_KEY).unwrap().1).unwrap();
        let text: String = [&extra[1..], &extra[2..]]
            .iter()
            .flat_map(|b| b.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)))
            .filter_map(|u| char::from_u32(u.into()))
            .collect();
        text.split("\"m_Crc\":").skip(1).map(|s| s.split(',').next().unwrap().trim().parse().unwrap()).collect()
    }

    #[test]
    fn an_untouched_game_gets_its_own_catalog() {
        for size in [Some(100), None] {
            let c = build(sample(), |_| size).unwrap();
            assert_eq!((c.hash.as_str(), c.json), (HASH, sample()));
        }
    }

    #[test]
    fn only_the_check_of_a_replaced_file_is_switched_off() {
        let build_with = |size| build(sample(), move |h| Some(if h == "aa" { size } else { 100 })).unwrap();
        let c = build_with(101);
        assert_eq!(c.replaced_files, ["aa"]);
        assert_eq!(c.json.len(), sample().len());
        assert_eq!(crcs(&c.json), [0, 42]);
        assert_eq!(c.hash.len(), 32);
        assert_ne!(c.hash, HASH);
        assert_eq!(c.hash, build_with(101).hash);
        assert_ne!(c.hash, build_with(102).hash, "a different replacement must be downloaded again");
    }

    #[test]
    fn a_damaged_catalog_is_an_error() {
        assert!(build(b"{}".to_vec(), |_| None).is_err());
    }
}
