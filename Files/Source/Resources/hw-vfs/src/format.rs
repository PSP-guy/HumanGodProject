//! Compact read-only `HWPK` v1 binary archive format for zero-copy `mmap` asset serving.
//!
//! Layout (little-endian):
//!   [0..4]   magic = b"HWPK"
//!   [4..8]   version = 1 (u32)
//!   [8..12]  entry_count (u32)
//!   [12..16] reserved = 0 (u32)
//!   [16 .. 16 + entry_count * 24] sorted index entries (ascending by `path_hash`):
//!       path_hash: u64 (xxh3_64 of lowercase forward-slash relative path)
//!       offset:    u64 (byte offset from start of file)
//!       size:      u32 (payload byte length)
//!       mime_id:   u32 (0=octet-stream, 1=webp, 2=png, 3=json, 4=html, 5=css, 6=js, 7=ico)
//!   [..]     contiguous raw asset payloads (zero per-file padding)

use xxhash_rust::xxh3::xxh3_64;

pub const MAGIC: [u8; 4] = *b"HWPK";
pub const VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 16;
pub const ENTRY_SIZE: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PakEntry {
    pub path_hash: u64,
    pub offset: u64,
    pub size: u32,
    pub mime_id: u32,
}

impl PakEntry {
    pub fn to_bytes(&self) -> [u8; ENTRY_SIZE] {
        let mut buf = [0u8; ENTRY_SIZE];
        buf[0..8].copy_from_slice(&self.path_hash.to_le_bytes());
        buf[8..16].copy_from_slice(&self.offset.to_le_bytes());
        buf[16..20].copy_from_slice(&self.size.to_le_bytes());
        buf[20..24].copy_from_slice(&self.mime_id.to_le_bytes());
        buf
    }

    pub fn from_bytes(b: &[u8]) -> Self {
        Self {
            path_hash: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            offset: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            size: u32::from_le_bytes(b[16..20].try_into().unwrap()),
            mime_id: u32::from_le_bytes(b[20..24].try_into().unwrap()),
        }
    }
}

pub fn normalize_asset_key(rel_path: &str) -> String {
    rel_path.trim().replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

pub fn hash_asset_key(rel_path: &str) -> u64 {
    let norm = normalize_asset_key(rel_path);
    xxh3_64(norm.as_bytes())
}

pub fn mime_id_for_ext(ext: &str) -> u32 {
    match ext.to_ascii_lowercase().as_str() {
        "webp" => 1,
        "png" => 2,
        "json" => 3,
        "html" | "htm" => 4,
        "css" => 5,
        "js" => 6,
        "ico" => 7,
        _ => 0,
    }
}

pub fn mime_str(mime_id: u32) -> &'static str {
    match mime_id {
        1 => "image/webp",
        2 => "image/png",
        3 => "application/json; charset=utf-8",
        4 => "text/html; charset=utf-8",
        5 => "text/css; charset=utf-8",
        6 => "application/javascript; charset=utf-8",
        7 => "image/x-icon",
        _ => "application/octet-stream",
    }
}
