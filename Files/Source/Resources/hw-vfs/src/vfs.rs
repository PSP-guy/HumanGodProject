//! Two-Layer Virtual File System (`AssetVfs`):
//!   Layer 1 (top):  `assets_patch/` incremental hot-update override directory
//!   Layer 2 (base): `assets.pak` read-only zero-copy `memmap2::Mmap` archive
//!
//! Includes transparent `.png` -> `.webp` fallback so UI code requesting `.png`
//! seamlessly receives 1080p WebP bytes with `image/webp` MIME type.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use memmap2::Mmap;

use crate::format::{
    hash_asset_key, mime_id_for_ext, mime_str, normalize_asset_key, PakEntry, ENTRY_SIZE, HEADER_SIZE, MAGIC, VERSION,
};

pub enum AssetBytes<'a> {
    Borrowed(&'a [u8]),
    Owned(Vec<u8>),
}

impl<'a> AsRef<[u8]> for AssetBytes<'a> {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Borrowed(s) => s,
            Self::Owned(v) => v.as_slice(),
        }
    }
}

pub struct PakArchive {
    mmap: Mmap,
    entry_count: usize,
}

impl PakArchive {
    pub fn open(pak_path: &Path) -> Result<Self> {
        let file = File::open(pak_path).with_context(|| format!("failed to open {}", pak_path.display()))?;
        // Safety: `assets.pak` is strictly read-only at runtime; hot updates go into `assets_patch/`.
        let mmap = unsafe { Mmap::map(&file)? };
        if mmap.len() < HEADER_SIZE {
            bail!("invalid HWPK archive (truncated header)");
        }
        if mmap[0..4] != MAGIC {
            bail!("invalid HWPK magic");
        }
        let ver = u32::from_le_bytes(mmap[4..8].try_into().unwrap());
        if ver != VERSION {
            bail!("unsupported HWPK version: {ver}");
        }
        let entry_count = u32::from_le_bytes(mmap[8..12].try_into().unwrap()) as usize;
        let min_len = HEADER_SIZE + entry_count * ENTRY_SIZE;
        if mmap.len() < min_len {
            bail!("invalid HWPK archive (truncated index table)");
        }
        Ok(Self { mmap, entry_count })
    }

    pub fn entry_count(&self) -> usize {
        self.entry_count
    }

    #[inline]
    fn entry_at(&self, idx: usize) -> PakEntry {
        let off = HEADER_SIZE + idx * ENTRY_SIZE;
        PakEntry::from_bytes(&self.mmap[off..off + ENTRY_SIZE])
    }

    /// Zero-copy O(log N) binary search over the memory-mapped index table.
    pub fn get_exact(&self, rel_path: &str) -> Option<(&[u8], &'static str)> {
        let target_hash = hash_asset_key(rel_path);
        let mut lo = 0usize;
        let mut hi = self.entry_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry = self.entry_at(mid);
            if entry.path_hash == target_hash {
                let start = entry.offset as usize;
                let end = start.checked_add(entry.size as usize)?;
                if end <= self.mmap.len() {
                    return Some((&self.mmap[start..end], mime_str(entry.mime_id)));
                }
                return None;
            } else if entry.path_hash < target_hash {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }
}

pub struct AssetVfs {
    base_pak: Option<PakArchive>,
    patch_dir: Option<PathBuf>,
}

impl AssetVfs {
    pub fn open(pak_path: Option<&Path>, patch_dir: Option<&Path>) -> Result<Self> {
        let base_pak = match pak_path {
            Some(p) if p.is_file() => Some(PakArchive::open(p)?),
            _ => None,
        };
        let patch_dir = patch_dir.map(|p| p.to_path_buf());
        Ok(Self { base_pak, patch_dir })
    }

    pub fn pak_entry_count(&self) -> usize {
        self.base_pak.as_ref().map(|p| p.entry_count()).unwrap_or(0)
    }

    /// Lookup order:
    ///   1. `assets_patch/` exact path (or `.webp` sibling if `.png` requested)
    ///   2. `assets.pak` zero-copy `mmap` exact path (or `.webp` sibling if `.png` requested)
    pub fn get(&self, rel_path: &str) -> Option<(AssetBytes<'_>, &'static str)> {
        let norm = normalize_asset_key(rel_path);
        if norm.is_empty() || norm.contains("..") {
            return None;
        }
        let webp_alt = norm.strip_suffix(".png").map(|stem| format!("{stem}.webp"));

        // Layer 1: incremental patch override dir
        if let Some(ref pdir) = self.patch_dir {
            for cand in std::iter::once(norm.as_str()).chain(webp_alt.as_deref()) {
                let fp = pdir.join(cand);
                if fp.is_file() {
                    if let Ok(bytes) = fs::read(&fp) {
                        let ext = fp.extension().and_then(|e| e.to_str()).unwrap_or("");
                        return Some((AssetBytes::Owned(bytes), mime_str(mime_id_for_ext(ext))));
                    }
                }
            }
        }

        // Layer 2: zero-copy read-only mmap base pak
        if let Some(ref pak) = self.base_pak {
            if let Some((slice, mime)) = pak.get_exact(&norm) {
                return Some((AssetBytes::Borrowed(slice), mime));
            }
            if let Some(ref alt) = webp_alt {
                if let Some((slice, mime)) = pak.get_exact(alt) {
                    return Some((AssetBytes::Borrowed(slice), mime));
                }
            }
        }
        None
    }
}
