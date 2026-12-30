//! Bosses, cracks and the trait harvest. The rules are in `hw_core::storage::{boss_ops, crack_ops, harvest_ops}`.

use axum::extract::State;

use hw_core::dto::{
    RequestBossChoiceAutoClear, RequestEndBossChoice, RequestEndCrackFloor, RequestEndHarvestStage,
    RequestEndTraitHarvest, RequestResetTraitHarvest, RequestStartBossChoice, RequestStartCrackFloor,
    RequestStartHarvestStage, RequestStartTraitHarvest, ResponseBossChoiceAutoClear, ResponseEndBossChoice,
    ResponseEndCrackFloor, ResponseEndHarvestStage, ResponseEndTraitHarvest, ResponseResetTraitHarvest,
    ResponseStartBossChoice, ResponseStartCrackFloor, ResponseStartHarvestStage, ResponseStartTraitHarvest,
};
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use super::stage::heroes;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn start_boss(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestStartBossChoice>) -> ApiResult {
    let (id, difficulty) = (req.boss_choice_id, req.boss_choice_difficulty_level);
    let party = heroes(&req.stage_event_party_info);
    let resp = ResponseStartBossChoice {
        stage_key: state.store.start_boss(DEFAULT_ACCOUNT, id, difficulty, party)?,
        result: ok_result(),
        boss_choice_id: id,
        boss_choice_difficulty_level: difficulty,
        stage_event_party_info: req.stage_event_party_info,
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_boss(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEndBossChoice>) -> ApiResult {
    let (reward, tickets) = state.store.end_boss(DEFAULT_ACCOUNT, req.stage_key)?;
    let resp = ResponseEndBossChoice {
        result: ok_result(),
        event_reward_data: Some(Box::new(reward)),
        changed_contents_ticket_datas: list(tickets),
    };
    Ok(msgpack_response(&resp))
}

pub async fn sweep_boss(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBossChoiceAutoClear>,
) -> ApiResult {
    let (id, difficulty) = (req.boss_choice_id, req.boss_choice_difficulty_level);
    let (reward, tickets) = state.store.sweep_boss(DEFAULT_ACCOUNT, id, difficulty)?;
    let resp = ResponseBossChoiceAutoClear {
        result: ok_result(),
        event_reward_data: Some(Box::new(reward)),
        changed_contents_ticket_datas: list(tickets),
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_crack(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestStartCrackFloor>) -> ApiResult {
    let (region, floor) = (req.crack_explore_region_id, req.crack_floor_number);
    let party = heroes(&req.stage_event_party_info);
    let resp = ResponseStartCrackFloor {
        stage_key: state.store.start_crack(DEFAULT_ACCOUNT, region, floor, party)?,
        result: ok_result(),
        stage_event_party_info: req.stage_event_party_info,
        crack_explore_region_id: region,
        crack_floor_number: floor,
        req_deep_crack_explore_data: req.req_deep_crack_explore_data,
        is_stage_reset: false,
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_crack(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEndCrackFloor>) -> ApiResult {
    let (floor, limit_floor) = (req.clear_crack_floor_number, req.clear_round_limit_floor_number_max);
    let end = state.store.end_crack(DEFAULT_ACCOUNT, req.stage_key, floor, limit_floor)?;
    let resp = ResponseEndCrackFloor {
        result: ok_result(),
        result_wealth: end.wealth,
        changed_item_datas: end.items,
        crack_floor_data: Some(Box::new(end.progress)),
        clear_reward_number_info: Some(Box::new(end.paid)),
        limit_round_reward_number_info: Some(Box::new(end.limit_paid)),
        is_stage_reset: end.new_week,
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_harvest_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartHarvestStage>,
) -> ApiResult {
    let party = heroes(&req.stage_event_party_info);
    let resp = ResponseStartHarvestStage {
        stage_key: state.store.start_harvest_battle(DEFAULT_ACCOUNT, req.harvest_table_id, party)?,
        result: ok_result(),
        harvest_table_id: req.harvest_table_id,
        stage_event_party_info: req.stage_event_party_info,
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_harvest_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndHarvestStage>,
) -> ApiResult {
    let (harvest, traits) = state.store.end_harvest_battle(DEFAULT_ACCOUNT, req.stage_key)?;
    let resp = ResponseEndHarvestStage {
        result: ok_result(),
        trait_latest_update_time: now_ms(),
        changed_trait_inventory_datas: list(traits),
        trait_harvest_data: Some(Box::new(harvest)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_guard(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartTraitHarvest>,
) -> ApiResult {
    let heroes = req.hero_idxs.unwrap_or_default();
    let harvest = state.store.start_guard(DEFAULT_ACCOUNT, req.harvest_table_id, &heroes)?;
    let resp = ResponseStartTraitHarvest { result: ok_result(), trait_harvest_data: Some(Box::new(harvest)) };
    Ok(msgpack_response(&resp))
}

pub async fn end_guard(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEndTraitHarvest>) -> ApiResult {
    let (harvest, traits) = state.store.end_guard(DEFAULT_ACCOUNT, req.harvest_table_id)?;
    let resp = ResponseEndTraitHarvest {
        result: ok_result(),
        trait_harvest_data: Some(Box::new(harvest)),
        trait_latest_update_time: now_ms(),
        changed_trait_inventory_datas: list(traits),
    };
    Ok(msgpack_response(&resp))
}

pub async fn stop_guard(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestResetTraitHarvest>,
) -> ApiResult {
    state.store.stop_guard(DEFAULT_ACCOUNT, req.harvest_table_id)?;
    let resp = ResponseResetTraitHarvest { result: ok_result(), harvest_table_id: req.harvest_table_id };
    Ok(msgpack_response(&resp))
}
