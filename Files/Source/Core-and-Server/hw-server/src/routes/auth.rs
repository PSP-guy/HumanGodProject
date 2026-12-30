//! Auth routes: `/auth/*-auth`, `/auth/re-login`, `/auth/regist-*`.

use axum::extract::State;

use hw_core::dto::{GameNoticeData, ResponseAuth, ResponseRegistAccount};
use hw_core::sanitizer::{build_sanitized_all_user_data, ok_result};
use hw_core::storage::now_ms;

use crate::api::{ApiError, ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

const MAX_NAME_CHARS: usize = 24;

/// Short enough and on one line. An empty name is up to the caller.
pub fn is_name(name: &str) -> bool {
    name.chars().count() <= MAX_NAME_CHARS && !name.chars().any(char::is_control)
}

async fn handle_auth_common(state: SharedState, is_relogin: bool) -> ApiResult {
    let (bundle, protagonist_added) = state.store.load_login_bundle(DEFAULT_ACCOUNT)?;
    let uid = bundle.account.uid;
    let registered = bundle.account.registered;
    let (aud, fixes) = build_sanitized_all_user_data(bundle);
    if protagonist_added {
        tracing::warn!("login: the protagonist was missing from the save and has been added");
    }
    for fix in fixes {
        tracing::warn!("login: left out: {fix}");
    }
    let mut result = ok_result();
    if let Some(r) = &mut result {
        r.game_notice_datas = Some(vec![Some(Box::new(local_notice()))]);
    }
    let ts_ms = now_ms();

    let resp = ResponseAuth {
        result,
        // True sends the player through the prologue and the name entry, which end in `/auth/regist-*`.
        is_regi_account: !registered,
        is_require_re_login: false,
        is_unreg_account: false,
        is_app_guard_auth_not_yet: false,
        unreg_end_date: 0,
        uid,
        server_sync_time: ts_ms / 1000, // seconds, unlike the times in the user data
        session_key: Some(format!("hw_rust_sess_{uid}_{ts_ms}")),
        sid: Some(format!("hw_rust_sid_{uid}")),
        user_datas: Some(Box::new(aud)),
        authenticated_platforms: Some(Vec::new()),
        push_alarm: 0,
        sanction_end_time: 0,
        sanction_reasion_table_id: 0,
        sanction_reasion_msg: Some(String::new()),
        is_re_login: is_relogin,
        access_token: Some(format!("hw_rust_tok_{uid}")),
        // 0 switches off the periodic anti-cheat check, which needs the official server.
        uncheater_timeout_sec: 0,
    };
    Ok(msgpack_response(&resp))
}

/// The client opens the first notice without checking that there is one.
fn local_notice() -> GameNoticeData {
    let title = || Some("Horizon Walker PS".to_string());
    let en = || Some("Local single-player server. Your progress is saved on this computer.".to_string());
    let zh = || Some("本地单机版。存档保存在本机。".to_string());
    GameNoticeData {
        title_text_kr: title(),
        msg_text_kr: en(),
        title_text_en: title(),
        msg_text_en: en(),
        title_text_jp: title(),
        msg_text_jp: en(),
        title_text_cn_sim: title(),
        msg_text_cn_sim: zh(),
        title_text_cn_tra: title(),
        msg_text_cn_tra: zh(),
        ..Default::default()
    }
}

/// All `/auth/regist-*` packets start with `RegistUserInfo`, which starts with name and surname.
/// The rest differs per platform and is not needed here.
pub async fn regist(State(state): State<SharedState>, Msgpack(req): Msgpack<serde_json::Value>) -> ApiResult {
    let text = |i: usize| req.get(0).and_then(|info| info.get(i)).and_then(|v| v.as_str()).unwrap_or("").trim();
    let name = text(0);
    if name.is_empty() || !is_name(name) || !is_name(text(1)) {
        return Err(ApiError::BadRequest(format!(
            "name and surname must be one line of at most {MAX_NAME_CHARS} characters"
        )));
    }
    state.store.register_account(DEFAULT_ACCOUNT, name, text(1))?;
    let resp = ResponseRegistAccount { result: ok_result(), access_token: Some("hw_rust_tok".into()) };
    Ok(msgpack_response(&resp))
}

pub async fn login(State(state): State<SharedState>) -> ApiResult {
    handle_auth_common(state, false).await
}

pub async fn re_login(State(state): State<SharedState>) -> ApiResult {
    handle_auth_common(state, true).await
}
