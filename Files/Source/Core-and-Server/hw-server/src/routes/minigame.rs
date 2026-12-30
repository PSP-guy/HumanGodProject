//! Mini games. The rules are in `hw_core::storage::minigame_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::sanitizer::ok_result;
use hw_core::shop_tables::signed_count;
use hw_core::storage::now_ms;

use super::shop::{accessory_time, list};
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn infos(State(state): State<SharedState>) -> ApiResult {
    let (scores, goals) = state.store.mini_games(DEFAULT_ACCOUNT)?;
    Ok(msgpack_response(&ResponseMiniGameAllPlayInfos {
        result: ok_result(),
        mini_game_play_datas: list(scores),
        mini_game_clear_reward_datas: list(goals),
    }))
}

pub async fn end(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestMiniGameEnd>) -> ApiResult {
    let log = [req.clear_log_target_value1, req.clear_log_target_value2, req.clear_log_target_value3];
    let end = state.store.end_mini_game(DEFAULT_ACCOUNT, req.mini_game_table_id, req.score, log)?;
    Ok(msgpack_response(&ResponseMiniGameEnd {
        result: ok_result(),
        cur_limited_mini_game_table_id: end.coins.event_game,
        mini_game_latest_update_time: now_ms(),
        max_score: end.best,
        limited_mini_game_weekly_item_count: end.coins.event as u16,
        regular_mini_game_weekly_item_count: end.coins.regular as u16,
        reward_item_datas: list(end.items),
        mini_game_clear_reward_data: list(vec![end.goals]),
    }))
}

pub async fn claim(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestReceiveMiniGameClearReward>,
) -> ApiResult {
    let (goals, got) = state.store.claim_mini_game(
        DEFAULT_ACCOUNT,
        req.mini_game_table_id,
        req.slot_idx,
        req.is_receive_all_clear_reward,
    )?;
    Ok(msgpack_response(&ResponseReceiveMiniGameClearReward {
        result: ok_result(),
        mini_game_latest_update_time: now_ms(),
        mini_game_clear_reward_data: Some(Box::new(goals)),
        changed_item_datas: list(got.items),
        hero_accessory_latest_update_time: accessory_time(!got.accessories.is_empty()),
        update_hero_accessory_datas: list(got.accessories),
    }))
}

pub async fn buy(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestBuyMiniGameShopItem>) -> ApiResult {
    let (sold, bought) =
        state.store.buy_mini_game(DEFAULT_ACCOUNT, req.shop_table_id, req.buy_shop_slot_idx, req.buy_cnt)?;
    Ok(msgpack_response(&ResponseBuyMiniGameShopItem {
        result: ok_result(),
        buy_shop_slot_idx: req.buy_shop_slot_idx,
        result_wealth: Some(Box::new(sold.wealth)),
        update_item_datas: list(sold.items),
        update_inheritance_datas: list(sold.weapons),
        add_lobby_table_id: sold.lobbies.first().copied().unwrap_or(0),
        update_buy_cnt: signed_count(bought),
    }))
}
