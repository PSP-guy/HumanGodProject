//! Inventory & Mail routes:
//! - POST `/items/use`
//! - POST `/items/use-lobby-bg-unlock-item`
//! - POST `/mail/get-mail-count`
//! - POST `/mail/get-mail-list`
//! - POST `/mail/get-mail-reward`

use axum::extract::State;

use hw_core::dto::{
    RequestGetMailCount, RequestGetMailReward, RequestUseItem, RequestUseLobbyBGUnlockItem, ResponseGetMailCount,
    ResponseGetMailList, ResponseGetMailReward, ResponseUseItem, ResponseUseLobbyBGUnlockItem, UsedItemNameChangeData,
};
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::storage::item_ops::Choice;
use hw_core::storage::now_ms;
use hw_core::storage::reward_ops::taken;

use super::auth::is_name;
use super::shop::{accessory_time, list};
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn use_item(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestUseItem>) -> ApiResult {
    let clean = |name: Option<String>| name.unwrap_or_default().trim().to_string();
    let names = req.used_item_name_change_datas.into_iter().flatten().flatten().next();
    let names = names.map(|n| (clean(n.change_ser_name), clean(n.change_nick_name)));
    if names.iter().any(|(surname, name)| !is_name(surname) || !is_name(name)) {
        return Err(anyhow::Error::from(GameError::InvalidValues).into());
    }
    let slots = req.used_slots.into_iter().flatten().flatten().map(|s| (s.slot_idx, s.count)).collect();
    let choice = Choice { slots, names };
    let changes = state.store.use_item(DEFAULT_ACCOUNT, req.req_item_idx, req.used_count, &choice)?;
    let resp = ResponseUseItem {
        result: ok_result(),
        req_item_idx: req.req_item_idx,
        used_count: req.used_count,
        update_item_datas: list(changes.items),
        result_wealth: Some(Box::new(changes.wealth)),
        update_inheritance_datas: list(changes.weapons),
        add_hero_datas: list(changes.heroes),
        // The client keeps its own name where this is empty.
        name_change_data: choice.names.map(|(surname, name)| {
            Box::new(UsedItemNameChangeData { change_ser_name: Some(surname), change_nick_name: Some(name) })
        }),
        hero_accessory_latest_update_time: accessory_time(!changes.accessories.is_empty()),
        update_hero_accessory_datas: list(changes.accessories),
    };
    Ok(msgpack_response(&resp))
}

pub async fn use_lobby_bg_unlock_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUseLobbyBGUnlockItem>,
) -> ApiResult {
    let ticket = req.consume_item_data.map_or(0, |c| c.item_idx);
    let paid = state.store.unlock_lobby(DEFAULT_ACCOUNT, req.lobby_table_id.into(), ticket)?;
    let resp = ResponseUseLobbyBGUnlockItem {
        result: ok_result(),
        unlock_lobby_table_id: req.lobby_table_id,
        update_item_data: Some(Box::new(paid)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn get_mail_count(
    State(state): State<SharedState>,
    Msgpack(_req): Msgpack<RequestGetMailCount>,
) -> ApiResult {
    let mail_count = state.store.mail_count(DEFAULT_ACCOUNT)?;
    let resp = ResponseGetMailCount { result: ok_result(), mail_count, gacha_discount_table_datas: Some(Vec::new()) };
    Ok(msgpack_response(&resp))
}

pub async fn get_mail_list(State(state): State<SharedState>) -> ApiResult {
    let mails = state.store.list_mails(DEFAULT_ACCOUNT)?.into_iter().map(|m| Some(Box::new(m))).collect();
    let resp = ResponseGetMailList { result: ok_result(), mail_datas: Some(mails), shop_check_key: now_ms() };
    Ok(msgpack_response(&resp))
}

pub async fn get_mail_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGetMailReward>,
) -> ApiResult {
    let claimed = state.store.claim_mails(DEFAULT_ACCOUNT, &req.recv_mail_idxs.unwrap_or_default())?;
    let resp = ResponseGetMailReward {
        result: ok_result(),
        result_wealth: Some(Box::new(claimed.changes.wealth)),
        changed_item_datas: Some(claimed.changes.items.into_iter().map(|i| Some(Box::new(i))).collect()),
        hero_datas: Some(Vec::new()),
        take_inheritance_datas: list(claimed.changes.weapons.into_iter().map(taken).collect()),
        update_ticekt_datas: Some(Vec::new()),
        update_hero_accessory_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: Some(Vec::new()),
        delete_mail_idxs: Some(claimed.done),
    };
    Ok(msgpack_response(&resp))
}
