//! Tutorial routes. The rules are in `hw_core::storage::tutorial_ops`.

use axum::extract::State;

use hw_core::dto::{
    RequestTutorialRewardHero, RequestUpdateTutotialStepBit, ResponseTutorialGacha, ResponseTutorialRewardHero,
    ResponseUpdateTutotialStepBit,
};
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn reward_heroes(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestTutorialRewardHero>,
) -> ApiResult {
    let (heroes, tutorial_step) =
        state.store.add_tutorial_heroes(DEFAULT_ACCOUNT, &req.hero_table_ids.unwrap_or_default())?;
    let resp = ResponseTutorialRewardHero { result: ok_result(), add_hero_datas: list(heroes), tutorial_step };
    Ok(msgpack_response(&resp))
}

/// A new save asks for this before the lobby opens and does not get in without an answer.
pub async fn gacha(State(state): State<SharedState>) -> ApiResult {
    let resp = ResponseTutorialGacha {
        result: ok_result(),
        gacha_waiting_infos: list(state.store.tutorial_gacha(DEFAULT_ACCOUNT)?),
        gacha_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn update_tutorial_step_bit(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUpdateTutotialStepBit>,
) -> ApiResult {
    let merged = state.store.update_tutorial_step_bit(DEFAULT_ACCOUNT, req.tutorial_step_bit)?;
    let resp = ResponseUpdateTutotialStepBit { result: ok_result(), update_tutotial_step_bit: merged };
    Ok(msgpack_response(&resp))
}
