//! Horizon Walker PS — Two-Layer Virtual File System (`hw-vfs`).

pub mod format;
pub mod packer;
pub mod vfs;

pub use packer::{pack_directory, PackStats};
pub use vfs::{AssetBytes, AssetVfs, PakArchive};

pub fn vfs_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn packs_reads_zero_copy_and_respects_patch_override() {
        let tmp = std::env::temp_dir().join(format!("hw_vfs_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src = tmp.join("static");
        let patch = tmp.join("assets_patch");
        fs::create_dir_all(src.join("hero_icons")).unwrap();
        fs::create_dir_all(patch.join("hero_icons")).unwrap();

        fs::write(src.join("hero_icons/clara.webp"), b"WEBP_BASE_CLARA").unwrap();
        fs::write(src.join("hero_icons/sample.webp"), b"WEBP_BASE_SAMPLE").unwrap();
        fs::write(patch.join("hero_icons/clara.webp"), b"WEBP_PATCHED_CLARA").unwrap();

        let pak_path = tmp.join("assets.pak");
        let stats = pack_directory(&src, &pak_path).unwrap();
        assert_eq!(stats.file_count, 2);

        let vfs = AssetVfs::open(Some(&pak_path), Some(&patch)).unwrap();
        assert_eq!(vfs.pak_entry_count(), 2);

        // 1) Patch layer overrides base pak (and .png transparently resolves to .webp!)
        let (bytes, mime) = vfs.get("hero_icons/clara.png").unwrap();
        assert_eq!(bytes.as_ref(), b"WEBP_PATCHED_CLARA");
        assert_eq!(mime, "image/webp");

        // 2) Unpatched asset served zero-copy directly from mmap
        let (bytes2, mime2) = vfs.get("hero_icons/sample.png").unwrap();
        assert!(matches!(bytes2, AssetBytes::Borrowed(_)));
        assert_eq!(bytes2.as_ref(), b"WEBP_BASE_SAMPLE");
        assert_eq!(mime2, "image/webp");

        // 3) Path traversal rejected
        assert!(vfs.get("../secret.txt").is_none());

        drop(vfs);
        let _ = fs::remove_dir_all(&tmp);
    }
}
