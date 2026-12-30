//! Files the client downloads before login:
//! - GET `/cdn/{platform}/{version}/{target}/{file}`: resource catalog
//! - GET `/localizedNotice/{language}/{branch}/{file}`: notice window

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::api::ApiResult;
use crate::{catalog, SharedState, RESOURCE_VERSION};

const NOTICE_IMAGE: &[u8] = include_bytes!("../../assets/local_notice.png");
const NOTICE_TEXT: &str = "Horizon Walker 本地单机版\n存档保存在本机。\n";
/// One line per notice: image/text. The client always opens notice 0, so the list must not be empty.
const NOTICE_LIST: &str = "local_notice.png/local_notice.txt\n";

fn file(mime: &'static str, body: impl IntoResponse) -> Response {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

pub async fn resource(
    State(state): State<SharedState>,
    Path((_platform, version, _target, name)): Path<(String, String, String, String)>,
) -> ApiResult {
    if version != RESOURCE_VERSION || !matches!(&*name, "catalog_default.hash" | "catalog_default.json" | "cache.json")
    {
        tracing::warn!("UNKNOWN_RESOURCE {version}/{name}");
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    // Without the game folder the client falls back to the catalog it was installed with.
    let Some(game_dir) = state.game_dir() else {
        tracing::warn!("{name}: the game folder is not set");
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let catalog =
        tokio::task::spawn_blocking(move || catalog::load(&game_dir)).await.map_err(anyhow::Error::from)??;
    if !catalog.replaced_files.is_empty() {
        tracing::info!("replaced resource files: {}", catalog.replaced_files.join(", "));
    }
    Ok(match &*name {
        "catalog_default.hash" => file("text/plain", catalog.hash),
        "catalog_default.json" => file("application/json", catalog.json),
        _ => axum::Json(serde_json::json!({
            "bundleBuildResults": [],
            "addressableVersion": version,
            "catalogHash": catalog.hash,
        }))
        .into_response(),
    })
}

pub async fn notice(Path((_language, _branch, name)): Path<(String, String, String)>) -> Response {
    match &*name {
        "NoticeInfo.txt" => file("text/plain; charset=utf-8", NOTICE_LIST),
        "local_notice.txt" => file("text/plain; charset=utf-8", NOTICE_TEXT),
        "local_notice.png" => file("image/png", NOTICE_IMAGE),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
