//! Zero-copy `AssetVfs` static asset serving (`/assets/{*path}`) + `/health`.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::SharedState;

pub async fn health(State(state): State<SharedState>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "engine": "hw-server-rust",
        "version": env!("CARGO_PKG_VERSION"),
        "pak_entries": state.vfs.pak_entry_count(),
    }))
}

/// The browser asks each time whether its copy is still right, so a replaced picture shows at once.
pub async fn serve_asset(State(state): State<SharedState>, Path(rel_path): Path<String>, asked: HeaderMap) -> Response {
    let of_mod = || {
        let name = rel_path.rsplit('/').next()?.strip_suffix(".png")?;
        // The browser finds out what kind of picture it is.
        Some((std::fs::read(state.mod_picture(name)?).ok()?, "image/png"))
    };
    let found = of_mod().or_else(|| state.vfs.get(&rel_path).map(|(data, mime)| (data.as_ref().to_vec(), mime)));
    match found {
        Some((data, mime)) => {
            let tag = format!("\"{:x}-{:x}\"", data.len(), fingerprint(&data));
            let keep = [(header::ETAG, tag.clone()), (header::CACHE_CONTROL, "no-cache".to_string())];
            if asked.get(header::IF_NONE_MATCH).is_some_and(|known| known.as_bytes() == tag.as_bytes()) {
                return (StatusCode::NOT_MODIFIED, keep).into_response();
            }
            (keep, [(header::CONTENT_TYPE, mime)], data).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// FNV-1a over whole words: quick, and only there to notice a change.
fn fingerprint(data: &[u8]) -> u64 {
    data.chunks(8).fold(0xcbf2_9ce4_8422_2325, |hash, part| {
        let mut word = [0; 8];
        word[..part.len()].copy_from_slice(part);
        (hash ^ u64::from_le_bytes(word)).wrapping_mul(0x0100_0000_01b3)
    })
}
