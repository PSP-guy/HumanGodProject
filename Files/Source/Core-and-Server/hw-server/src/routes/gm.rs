//! Local GM & Save Editor JSON APIs for `hw-launcher` WebView2 UI:
//! - GET  `/api/gm/summary`
//! - POST `/api/gm/currency`
//! - POST `/api/gm/grant-hero`
//! - POST `/api/gm/send-mail`
//! - POST `/api/gm/friendship`
//! - POST `/api/gm/skip-tutorial`
//! - POST `/api/gm/reset-save`

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use hw_core::game_error::GameError;
use hw_core::game_tables::tables;
use hw_core::shop_tables::shop_tables;
use hw_core::storage::backup::BackupKind;
use hw_core::storage::ledger::{self, Good};

use crate::{SharedState, DEFAULT_ACCOUNT};

fn internal(e: anyhow::Error) -> (StatusCode, String) {
    tracing::error!("GM action failed: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("操作失败，存档没有改动：{e:#}"))
}

#[derive(Serialize)]
pub struct GmSummary {
    pub nickname: String,
    pub gold: i64,
    pub cash: i32,
    pub cash_free: i32,
    pub hero_count: usize,
    pub item_count: usize,
    pub stage_clear_count: usize,
    pub chat_count: usize,
    pub board_count: usize,
}

#[derive(Deserialize)]
pub struct SetCurrencyReq {
    pub gold: i64,
    pub cash: i32,
    pub cash_free: i32,
}

#[derive(Deserialize)]
pub struct GrantHeroReq {
    pub hero_table_id: i32,
}

#[derive(Deserialize)]
pub struct SendMailReq {
    #[serde(default)]
    pub gold: i64,
    #[serde(default)]
    pub cash_free: i32,
    #[serde(default)]
    pub item_id: i32,
    #[serde(default)]
    pub item_count: i32,
}

#[derive(Deserialize)]
pub struct SetFriendshipReq {
    pub hero_idx: i64,
    pub friendship_lv: u8,
    pub friendship_score: u16,
}

#[derive(Serialize)]
pub struct GmOk {
    pub ok: bool,
    pub message: String,
}

pub async fn summary(State(state): State<SharedState>) -> Result<Json<GmSummary>, (StatusCode, String)> {
    let bundle = state.store.load_account_bundle(DEFAULT_ACCOUNT).map_err(internal)?;
    let stages = state.store.load_stage_events(DEFAULT_ACCOUNT).map_err(internal)?;
    let chats = state.store.load_app_chattings(DEFAULT_ACCOUNT).map_err(internal)?;
    let boards = state.store.load_app_boards(DEFAULT_ACCOUNT).map_err(internal)?;
    Ok(Json(GmSummary {
        nickname: bundle.account.nickname,
        gold: bundle.account.gold,
        cash: bundle.account.cash,
        cash_free: bundle.account.cash_free,
        hero_count: bundle.heroes.len(),
        item_count: bundle.items.len(),
        stage_clear_count: stages.len(),
        chat_count: chats.len(),
        board_count: boards.len(),
    }))
}

pub async fn set_currency(
    State(state): State<SharedState>,
    Json(req): Json<SetCurrencyReq>,
) -> Result<Json<GmOk>, (StatusCode, String)> {
    state.store.gm_set_currency(DEFAULT_ACCOUNT, req.gold, req.cash, req.cash_free).map_err(internal)?;
    Ok(Json(GmOk { ok: true, message: "currency updated".to_string() }))
}

pub async fn grant_hero(
    State(state): State<SharedState>,
    Json(req): Json<GrantHeroReq>,
) -> Result<Json<GmOk>, (StatusCode, String)> {
    let h = state.store.add_hero(DEFAULT_ACCOUNT, req.hero_table_id).map_err(internal)?;
    Ok(Json(GmOk { ok: true, message: format!("granted hero_idx={} (table_id={})", h.hero_idx, h.hero_table_id) }))
}

pub async fn send_mail(
    State(state): State<SharedState>,
    Json(req): Json<SendMailReq>,
) -> Result<Json<GmOk>, (StatusCode, String)> {
    let refuse = |why: String| (StatusCode::BAD_REQUEST, format!("邮件没有发送：{why}"));
    let mut goods = Vec::new();
    if req.gold != 0 {
        goods.push(Good::Gold(req.gold));
    }
    if req.cash_free != 0 {
        goods.push(Good::CashFree(req.cash_free));
    }
    if req.item_id != 0 {
        goods.push(Good::Item { id: req.item_id, count: req.item_count });
    }
    if shop_tables().abandoned_items.contains(&req.item_id) {
        return Err(refuse(format!("编号 {} 是游戏里的废弃道具，没有来源也没有用处", req.item_id)));
    }
    if goods.is_empty() {
        return Err(refuse("请至少填写一种奖励".to_string()));
    }
    ledger::validate(&goods).map_err(|e| {
        refuse(match e {
            GameError::UnknownItem => format!("游戏里没有编号为 {} 的道具", req.item_id),
            _ => "数量必须大于 0".to_string(),
        })
    })?;
    state.store.send_mail(DEFAULT_ACCOUNT, "本地邮件", "由启动器发送。", &goods, 30).map_err(internal)?;
    let item =
        tables().item_name(req.item_id).filter(|n| !n.is_empty()).map(|n| format!("（{n} x{}）", req.item_count));
    Ok(Json(GmOk {
        ok: true, message: format!("邮件已发送{}，请在游戏邮箱领取", item.unwrap_or_default())
    }))
}

pub async fn skip_tutorial(State(state): State<SharedState>) -> Result<Json<GmOk>, (StatusCode, String)> {
    state.store.gm_skip_tutorial(DEFAULT_ACCOUNT).map_err(internal)?;
    Ok(Json(GmOk { ok: true, message: "已跳过教程，请重新登录游戏".to_string() }))
}

pub async fn set_friendship(
    State(state): State<SharedState>,
    Json(req): Json<SetFriendshipReq>,
) -> Result<Json<GmOk>, (StatusCode, String)> {
    state
        .store
        .gm_set_hero_friendship(DEFAULT_ACCOUNT, req.hero_idx, req.friendship_lv, req.friendship_score)
        .map_err(internal)?;
    Ok(Json(GmOk { ok: true, message: "friendship updated".to_string() }))
}

pub async fn reset_save(State(state): State<SharedState>) -> Result<Json<GmOk>, (StatusCode, String)> {
    let backup = state.store.create_backup(BackupKind::BeforeReset).map_err(internal)?;
    state.store.gm_reset_account(DEFAULT_ACCOUNT).map_err(internal)?;
    Ok(Json(GmOk { ok: true, message: format!("已重新开始。原存档备份在 {}", backup.display()) }))
}
