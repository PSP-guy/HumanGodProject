//! CLI packer (`hw_pak`): packs a static asset directory into a single `assets.pak`,
//! and optionally runs a 10,000-lookup zero-copy `mmap` latency benchmark (`--bench`).

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, Result};
use hw_vfs::{pack_directory, AssetVfs};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        bail!("Usage: hw_pak <src_static_dir> <out_assets.pak> [--bench]");
    }
    let src = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    let bench = args.iter().any(|a| a == "--bench");

    let t0 = Instant::now();
    let stats = pack_directory(&src, &out)?;
    println!(
        "[hw_pak] Packed {} files ({:.2} MB payload) -> {} ({:.2} MB) in {:.2}s",
        stats.file_count,
        stats.payload_bytes as f64 / 1_000_000.0,
        out.display(),
        stats.total_pak_bytes as f64 / 1_000_000.0,
        t0.elapsed().as_secs_f64()
    );

    if bench {
        let vfs = AssetVfs::open(Some(&out), None)?;
        let probes = [
            "hero_full_art/UI_Icon_Hero_Full_Clara_N01.png",
            "live_event_banners/Texture_LiveEvent_Winter_2025_BG.png",
            "skin_portraits/UI_Icon_Hero_Charlotte_N01.png",
            "gm_panel.html",
        ];
        let mut hits = 0usize;
        let mut total_bytes = 0usize;
        let tb = Instant::now();
        let iters = 10_000usize;
        for i in 0..iters {
            let key = probes[i % probes.len()];
            if let Some((data, _mime)) = vfs.get(key) {
                hits += 1;
                total_bytes += data.as_ref().len();
            }
        }
        let elapsed_us = tb.elapsed().as_secs_f64() * 1_000_000.0;
        println!(
            "[hw_pak][bench] {} lookups ({} hits, {} bytes mapped) in {:.2} ms -> {:.3} us/lookup (zero-copy mmap)",
            iters,
            hits,
            total_bytes,
            elapsed_us / 1000.0,
            elapsed_us / iters as f64
        );
    }
    Ok(())
}
