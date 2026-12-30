//! Tribute, attendance and the thanks for a review.
//! The rules are in `hw_core::storage::{tribute_ops, attendance_ops}`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;

use super::lobby::ok_base;
use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn receive(State(state): State<SharedState>) -> ApiResult {
    let paid = state.store.take_tribute(DEFAULT_ACCOUNT)?;
    Ok(msgpack_response(&ResponseReceiveTribute {
        result: ok_result(),
        tribute_latest_update_time: paid.state.collected_at,
        result_wealth: Some(Box::new(paid.changes.wealth)),
        reward_item_datas: list(paid.changes.items),
        hero_update_exp_datas: list(paid.levels),
    }))
}

/// Free boosts belong to a membership that this version does not sell.
pub async fn boost(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestReceiveTributeBoost>) -> ApiResult {
    if req.is_free_boost {
        return Err(anyhow::Error::from(GameError::TributeBoostLimit).into());
    }
    let paid = state.store.boost_tribute(DEFAULT_ACCOUNT)?;
    Ok(msgpack_response(&ResponseReceiveTributeBoost {
        result: ok_result(),
        tribute_boost_count: paid.state.boosts as i8,
        free_tribute_boost_remain_count: 0,
        result_wealth: Some(Box::new(paid.changes.wealth)),
        reward_item_datas: list(paid.changes.items),
        hero_update_exp_datas: list(paid.levels),
    }))
}

pub async fn attendance(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestRegularAttendanceReward>,
) -> ApiResult {
    let (id, day) = (req.attendance_id, req.reward_cnt);
    let got = state.store.claim_attendance(DEFAULT_ACCOUNT, id, req.new_return_attendance_type, day)?;
    Ok(msgpack_response(&ResponseRegularAttendanceReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.wealth)),
        reward_item_datas: list(got.items),
        get_reward_cnt: day,
        is_refresh: false,
    }))
}

pub async fn review(State(state): State<SharedState>) -> ApiResult {
    state.store.reward_review(DEFAULT_ACCOUNT)?;
    ok_base().await
}

/// Purchases are delivered at once, so none is ever pending.
pub async fn pending_packets() -> ApiResult {
    Ok(msgpack_response(&ResponseGetPendingPacketData { result: ok_result(), pending_purchase_data: Some(Vec::new()) }))
}
