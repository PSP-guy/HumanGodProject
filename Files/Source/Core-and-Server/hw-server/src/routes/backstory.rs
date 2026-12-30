//! Special operations. The rules are in `hw_core::storage::backstory_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use super::stage::heroes;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn infos(State(state): State<SharedState>) -> ApiResult {
    Ok(msgpack_response(&ResponseAllBackStoryStageInfos {
        result: ok_result(),
        back_story_stage_latest_update_time: now_ms(),
        back_sory_stage_datas: list(state.store.story_state(DEFAULT_ACCOUNT)?.clears),
        back_story_shop_limited_item_infos: list(state.store.story_shops(DEFAULT_ACCOUNT)?),
    }))
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartBackStoryBattle>,
) -> ApiResult {
    let party = heroes(&req.stage_event_party_info);
    let stage_key = state.store.start_story(DEFAULT_ACCOUNT, req.back_story_id, req.ex_battle_table_id, party)?;
    Ok(msgpack_response(&ResponseStartBackStoryBattle {
        result: ok_result(),
        stage_key,
        ex_battle_table_id: req.ex_battle_table_id,
        stage_event_party_info: req.stage_event_party_info,
    }))
}

pub async fn end_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndBackStoryBattle>,
) -> ApiResult {
    let end = state.store.end_story(DEFAULT_ACCOUNT, req.stage_key, req.clear_round)?;
    Ok(msgpack_response(&ResponseEndBackStoryBattle {
        result: ok_result(),
        back_story_stage_latest_update_time: end.at_ms,
        back_sory_stage_data: Some(Box::new(end.best)),
        reward_item_datas: list(end.changes.items),
    }))
}

pub async fn select_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestSelectBackStoryRewardId>,
) -> ApiResult {
    let (stage, paid) = state.store.select_story(DEFAULT_ACCOUNT, req.req_ex_battle_id)?;
    Ok(msgpack_response(&ResponseSelectBackStoryRewardId {
        result: ok_result(),
        back_story_reward_update_time: paid.state.since,
        back_sory_stage_data: Some(Box::new(stage)),
        reward_item_datas: list(paid.changes.items),
    }))
}

pub async fn receive_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestReceiveBackStoryReward>,
) -> ApiResult {
    let paid = if req.is_boost {
        state.store.boost_story(DEFAULT_ACCOUNT)?
    } else {
        state.store.collect_story(DEFAULT_ACCOUNT)?
    };
    Ok(msgpack_response(&ResponseReceiveBackStoryReward {
        result: ok_result(),
        back_story_reward_update_time: paid.state.since,
        backstory_boost_count: paid.state.boosts as i8,
        is_boost: req.is_boost,
        result_wealth: Some(Box::new(paid.changes.wealth)),
        reward_item_datas: list(paid.changes.items),
    }))
}

pub async fn buy(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestBuyBackStoryShopItem>) -> ApiResult {
    let (sold, info) = state.store.buy_story(
        DEFAULT_ACCOUNT,
        req.back_story_id,
        req.is_limited_shop_item,
        req.buy_shop_item_table_id,
        req.buy_cnt.into(),
    )?;
    Ok(msgpack_response(&ResponseBuyBackStoryShopItem {
        result: ok_result(),
        back_story_stage_latest_update_time: now_ms(),
        result_wealth: Some(Box::new(sold.wealth)),
        update_item_datas: list(sold.items),
        update_inheritance_datas: list(sold.weapons),
        update_ticket_datas: Some(Vec::new()),
        add_lobby_table_id: sold.lobbies.first().copied().unwrap_or(0),
        update_back_story_limited_shop_info: info.map(Box::new),
    }))
}
