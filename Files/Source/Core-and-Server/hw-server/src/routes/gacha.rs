//! Gacha routes. The rules are in `hw_core::storage::gacha_ops`.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::storage::gacha_ops::Payment;
use hw_core::storage::now_ms;
use hw_core::storage::reward_ops::taken;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn refresh_waiting_list(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGachaRefreshWaitingList>,
) -> ApiResult {
    let how = Payment { kind: req.gacha_consume_type, ticket_idx: req.item_idx };
    let done = state.store.search_gacha(
        DEFAULT_ACCOUNT,
        req.gacha_table_group_id,
        how,
        req.gacha_discount_idx,
        state.ex_rate(),
    )?;
    let resp = ResponseGachaRefreshWaitingList {
        result: ok_result(),
        result_wealth: Some(Box::new(done.paid.wealth)),
        gacha_waiting_infos: list(done.found),
        gacha_info_data: Some(Box::new(done.points)),
        changed_item_data: done.paid.items.into_iter().next().map(Box::new),
        gacha_discount_idx: req.gacha_discount_idx,
        ret_discount_use_count: 0,
        is_daily_reset: false,
        gacha_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn gacha_contract(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGachaContract>,
) -> ApiResult {
    let how = Payment { kind: req.gacha_consume_type, ticket_idx: req.item_idx };
    let got = state.store.contract_gacha(DEFAULT_ACCOUNT, req.contract_check_idx, how)?;
    let resp = ResponseGachaContract {
        result: ok_result(),
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        added_hero_data: got.heroes.into_iter().next().map(Box::new),
        take_inheritance_datas: list(got.weapons.into_iter().map(taken).collect()),
        shop_limited_in_app_item_data: got.offers.into_iter().next().map(Box::new),
        bonus_gold: 0,
        bonus_cash: 0,
        bonus_item_datas: Some(Vec::new()),
        bonus_inheritance_datas: Some(Vec::new()),
        bonus_ticekt_datas: Some(Vec::new()),
        gacha_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn refresh_dash(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestRerollGachaRefreshWaitingList>,
) -> ApiResult {
    if req.is_free_reroll_gacha == 0 {
        return Err(anyhow::Error::from(GameError::BannerOver).into());
    }
    let (count, found) = state.store.refresh_dash(DEFAULT_ACCOUNT)?;
    let resp = ResponseRerollGachaRefreshWaitingList {
        result: ok_result(),
        free_reroll_gacha_count: count,
        paid_reroll_gacha_count: 0,
        reroll_gacha_waiting_infos: list(found),
        is_daily_reset: false,
    };
    Ok(msgpack_response(&resp))
}

pub async fn contract_dash(State(state): State<SharedState>) -> ApiResult {
    let (count, got) = state.store.contract_dash(DEFAULT_ACCOUNT)?;
    let resp = ResponseFreeRerollGachaContract {
        result: ok_result(),
        free_reroll_gacha_count: count,
        changed_item_datas: list(got.items),
        added_hero_datas: list(got.heroes),
        shop_limited_in_app_item_datas: list(got.offers),
    };
    Ok(msgpack_response(&resp))
}

/// The focus search, the paid start dash and both weapon dashes ended long before this version. The client does not
/// show them; whoever asks anyway hears that they are over.
pub async fn banner_over() -> ApiResult {
    Err(anyhow::Error::from(GameError::BannerOver).into())
}
