//! Standalone headless `hw-server` binary (with `mimalloc` global allocator).
//! Usage:
//!   hw-server [--host 127.0.0.1] [--port 10091] [--db path/to/save.db] [--pak path/to/assets.pak] [--game-dir path/to/game]

use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use hw_core::storage::NormalizedStore;
use hw_server::{serve, AppState};
use hw_vfs::AssetVfs;
use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 10091;
    let mut db_path = PathBuf::from("data/hw_rust_save.db");
    let mut pak_path: Option<PathBuf> = None;
    let mut patch_dir: Option<PathBuf> = None;
    let mut game_dir: Option<PathBuf> = None;

    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].parse()?;
                i += 2;
            }
            "--db" if i + 1 < args.len() => {
                db_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--pak" if i + 1 < args.len() => {
                pak_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--patch-dir" if i + 1 < args.len() => {
                patch_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--game-dir" if i + 1 < args.len() => {
                game_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            _ => i += 1,
        }
    }

    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let store = NormalizedStore::open(&db_path)?;
    let vfs = AssetVfs::open(pak_path.as_deref(), patch_dir.as_deref())?;
    let state = Arc::new(AppState::new(store, vfs, format!("http://{host}:{port}"), game_dir));
    serve(addr, state).await
}
