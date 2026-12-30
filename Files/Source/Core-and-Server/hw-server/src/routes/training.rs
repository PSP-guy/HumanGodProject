//! Special training. The rules are in `hw_core::storage::training_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use super::stage::heroes;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn infos(State(state): State<SharedState>) -> ApiResult {
    Ok(msgpack_response(&ResponseAllSpecialTraningInfos {
        result: ok_result(),
        special_traning_latest_update_time: now_ms(),
        special_traning_datas: list(state.store.training_records(DEFAULT_ACCOUNT)?),
    }))
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartSpecialTraningBattle>,
) -> ApiResult {
    let party = heroes(&req.stage_event_party_info);
    let stage_key = state.store.start_special_training(DEFAULT_ACCOUNT, req.special_traning_table_id, party)?;
    Ok(msgpack_response(&ResponseStartSpecialTraningBattle {
        result: ok_result(),
        stage_key,
        special_traning_table_id: req.special_traning_table_id,
        stage_event_party_info: req.stage_event_party_info,
    }))
}

pub async fn end_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndSpecialTraningBattle>,
) -> ApiResult {
    let end = state.store.end_special_training(DEFAULT_ACCOUNT, req.stage_key, req.score)?;
    Ok(msgpack_response(&ResponseEndSpecialTraningBattle {
        result: ok_result(),
        special_traning_latest_update_time: now_ms(),
        total_score: end.total,
        special_traning_data: Some(Box::new(end.record)),
        event_reward_data: Some(Box::new(end.reward)),
    }))
}

pub async fn reward(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestSpecialTraningReward>) -> ApiResult {
    let got = state.store.claim_training(DEFAULT_ACCOUNT, req.req_reward_level)?;
    Ok(msgpack_response(&ResponseSpecialTraningReward {
        result: ok_result(),
        reward_level: req.req_reward_level,
        result_wealth: Some(Box::new(got.wealth)),
        update_item_datas: list(got.items),
    }))
}
