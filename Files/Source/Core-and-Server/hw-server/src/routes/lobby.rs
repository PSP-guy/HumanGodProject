//! Lobby & telemetry routes: `/lobby/send-steam-firebase-ga4-event`, `/lobby/change-nickname`, and the
//! accessories the client loads on the way into the lobby.

use axum::extract::State;

use hw_core::dto::{ResponseHeroAccessoryInventoryInfos, ResponsePktBase};
use hw_core::sanitizer::ok_result;

use super::auth::is_name;
use crate::api::{ApiError, ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn ok_base() -> ApiResult {
    let resp = ResponsePktBase { result: ok_result() };
    Ok(msgpack_response(&resp))
}

/// Request body is `[new_name, ...]`; the packet has no entry in the exported schema.
pub async fn change_nickname(State(state): State<SharedState>, Msgpack(req): Msgpack<serde_json::Value>) -> ApiResult {
    let name = req.get(0).and_then(|v| v.as_str()).unwrap_or("").trim();
    if name.is_empty() || !is_name(name) {
        return Err(ApiError::BadRequest("nickname must be one short line".into()));
    }
    state.store.update_nickname(DEFAULT_ACCOUNT, name)?;
    ok_base().await
}

pub async fn accessory_infos(State(state): State<SharedState>) -> ApiResult {
    let owned = state.store.accessories(DEFAULT_ACCOUNT)?;
    Ok(msgpack_response(&ResponseHeroAccessoryInventoryInfos {
        result: ok_result(),
        hero_accessory_datas: Some(owned.into_iter().map(|a| Some(Box::new(a))).collect()),
    }))
}
