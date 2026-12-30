//! Deterministic single-file `assets.pak` builder using parallel file reading.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use walkdir::WalkDir;

use crate::format::{
    hash_asset_key, mime_id_for_ext, normalize_asset_key, PakEntry, ENTRY_SIZE, HEADER_SIZE, MAGIC, VERSION,
};

#[derive(Debug, Clone)]
pub struct PackStats {
    pub file_count: usize,
    pub payload_bytes: u64,
    pub total_pak_bytes: u64,
}

pub fn pack_directory(src_dir: &Path, out_pak: &Path) -> Result<PackStats> {
    if !src_dir.is_dir() {
        bail!("source asset directory does not exist: {}", src_dir.display());
    }

    let paths: Vec<_> = WalkDir::new(src_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();

    // Parallel read + hash
    let mut items: Vec<(u64, String, u32, Vec<u8>)> = paths
        .par_iter()
        .map(|p| -> Result<(u64, String, u32, Vec<u8>)> {
            let rel = p
                .strip_prefix(src_dir)
                .with_context(|| format!("strip_prefix failed for {}", p.display()))?
                .to_string_lossy()
                .to_string();
            let norm = normalize_asset_key(&rel);
            let h = hash_asset_key(&norm);
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            let mime_id = mime_id_for_ext(ext);
            let data = fs::read(p).with_context(|| format!("failed to read {}", p.display()))?;
            Ok((h, norm, mime_id, data))
        })
        .collect::<Result<Vec<_>>>()?;

    // Sort strictly ascending by xxh3_64 hash for O(log N) binary search in mmap
    items.sort_unstable_by_key(|x| x.0);

    // Check for hash collision (practically impossible for 64-bit xxh3, still verified!)
    for w in items.windows(2) {
        if w[0].0 == w[1].0 {
            bail!("xxh3_64 hash collision between '{}' and '{}'", w[0].1, w[1].1);
        }
    }

    let count = items.len();
    let data_start = (HEADER_SIZE + count * ENTRY_SIZE) as u64;
    let mut entries = Vec::with_capacity(count);
    let mut cur_offset = data_start;
    let mut payload_bytes = 0u64;

    for (h, _norm, mime_id, data) in &items {
        let sz = u32::try_from(data.len()).context("single asset exceeds 4 GiB")?;
        entries.push(PakEntry { path_hash: *h, offset: cur_offset, size: sz, mime_id: *mime_id });
        cur_offset += data.len() as u64;
        payload_bytes += data.len() as u64;
    }

    if let Some(parent) = out_pak.parent() {
        fs::create_dir_all(parent)?;
    }
    let f = File::create(out_pak).with_context(|| format!("failed to create {}", out_pak.display()))?;
    let mut w = BufWriter::with_capacity(1024 * 1024, f);

    // Write 16-byte header
    w.write_all(&MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;
    w.write_all(&(count as u32).to_le_bytes())?;
    w.write_all(&0u32.to_le_bytes())?;

    // Write sorted index table
    for e in &entries {
        w.write_all(&e.to_bytes())?;
    }

    // Write contiguous payloads
    for (_h, _norm, _mime, data) in &items {
        w.write_all(data)?;
    }
    w.flush()?;

    Ok(PackStats { file_count: count, payload_bytes, total_pak_bytes: cur_offset })
}
