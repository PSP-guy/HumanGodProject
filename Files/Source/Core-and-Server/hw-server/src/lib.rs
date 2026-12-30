//! Horizon Walker PS — Modular Rust Local Server Library (`hw-server`).
//! Reusable both standalone (`hw-server.exe` for black-box QA) and embedded inside `hw-launcher`.

pub mod api;
pub mod catalog;
pub mod event_pages;
pub mod guard;
pub mod news;
pub mod routes;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use anyhow::Result;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use hw_core::storage::NormalizedStore;
use hw_vfs::AssetVfs;

/// The single local save shared by login, gameplay routes, GM tools and backups.
/// Game requests after login carry no account id, so login must not pick another one.
pub const DEFAULT_ACCOUNT: &str = "local_commander";

/// Resource version of the supported game build.
pub const RESOURCE_VERSION: &str = "1.61.1";

/// The mods that are turned on.
#[derive(Default)]
struct Mods {
    /// What `hooks::mods` of the patch reads.
    files: String,
    /// Their pictures for the launcher, by the name in the game.
    pictures: BTreeMap<String, PathBuf>,
}

pub struct AppState {
    pub store: NormalizedStore,
    pub vfs: AssetVfs,
    pub public_base_url: String,
    pub told: news::Told,
    /// The launcher can change it while the server runs.
    game_dir: RwLock<Option<PathBuf>>,
    /// See `event_pages`.
    pub event_pages: Option<PathBuf>,
    /// Multiplies the chance of an EX result in the gacha; 1 is the original game.
    ex_rate: AtomicU32,
    mods: RwLock<Mods>,
}

impl AppState {
    pub fn new(store: NormalizedStore, vfs: AssetVfs, public_base_url: String, game_dir: Option<PathBuf>) -> Self {
        let told = news::Told::default();
        Self {
            store,
            vfs,
            public_base_url,
            told,
            game_dir: RwLock::new(game_dir),
            event_pages: None,
            ex_rate: AtomicU32::new(1),
            mods: RwLock::default(),
        }
    }

    pub fn game_dir(&self) -> Option<PathBuf> {
        self.game_dir.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn ex_rate(&self) -> u32 {
        self.ex_rate.load(Ordering::Relaxed)
    }

    pub fn set_ex_rate(&self, rate: u32) {
        self.ex_rate.store(rate, Ordering::Relaxed);
    }

    pub fn mods(&self) -> String {
        self.mods.read().unwrap_or_else(PoisonError::into_inner).files.clone()
    }

    pub fn mod_picture(&self, name: &str) -> Option<PathBuf> {
        self.mods.read().unwrap_or_else(PoisonError::into_inner).pictures.get(name).cloned()
    }

    pub fn set_mods(&self, files: String, pictures: BTreeMap<String, PathBuf>) {
        *self.mods.write().unwrap_or_else(PoisonError::into_inner) = Mods { files, pictures };
    }

    pub fn set_game_dir(&self, dir: Option<PathBuf>) {
        *self.game_dir.write().unwrap_or_else(PoisonError::into_inner) = dir;
    }
}

pub type SharedState = Arc<AppState>;

pub fn server_banner() -> String {
    format!("hw-server {} (core={}, vfs={})", env!("CARGO_PKG_VERSION"), hw_core::core_version(), hw_vfs::vfs_version())
}

pub fn msgpack_response<T: Serialize>(dto: &T) -> Response {
    match rmp_serde::to_vec(dto) {
        Ok(bytes) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/x-msgpack")], bytes).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("msgpack serialize error: {e}")).into_response(),
    }
}

/// Request log and management API protection, applied around every route.
pub fn with_guards(app: axum::Router, bound: SocketAddr) -> axum::Router {
    app.layer(axum::middleware::from_fn_with_state(bound, guard::reject_foreign_origin))
        .layer(axum::middleware::from_fn(guard::log_requests))
}

pub async fn serve(addr: SocketAddr, mut state: SharedState) -> Result<()> {
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) if addr.ip().is_loopback() && e.kind() == std::io::ErrorKind::AddrInUse => {
            tracing::warn!("{addr} unavailable ({e}), using a free local port");
            tokio::net::TcpListener::bind(SocketAddr::new(addr.ip(), 0)).await?
        }
        Err(e) => return Err(e.into()),
    };
    let bound = listener.local_addr()?;
    if bound != addr {
        // The standalone server has not shared the state with a router yet.
        let state = Arc::get_mut(&mut state).ok_or_else(|| anyhow::anyhow!("无法更新正在使用的服务地址"))?;
        state.public_base_url = format!("http://{bound}");
    }
    let app = with_guards(routes::router(state), bound);
    tracing::info!("{} listening on http://{}", server_banner(), bound);
    axum::serve(listener, app).await?;
    Ok(())
}
