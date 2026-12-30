//! Main, sub and daily stages, and the saved rounds of every kind of battle.
//! The rules are in `hw_core::storage::{stage_ops, battle_state}`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    BattleInfo, RequestBattleRoundReturn, RequestEndDailyStageBattle, RequestEndStageBattle, RequestGetBattleInfo,
    RequestResetPlayInfo, RequestSaveBattleInfo, RequestStartDailyStageBattle, RequestStartStageBattle,
    ResponseAllStageEventInfos, ResponseBattleRoundReturn, ResponseEndDailyStageBattle, ResponseEndStageBattle,
    ResponseGetBattleInfo, ResponsePktBase, ResponseSaveBattleInfo, ResponseStartDailyStageBattle,
    ResponseStartStageBattle, StageEventPartyInfo,
};
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::{list, List};
use crate::api::{ApiError, ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

/// Heroes of a party; empty slots and lent heroes come as -1 or 0.
pub(super) fn heroes(party: &Option<Box<StageEventPartyInfo>>) -> &[i64] {
    party.as_ref().and_then(|p| p.hero_idxs.as_deref()).unwrap_or_default()
}

/// Guest heroes of a story battle. The entrance scene of the client takes any list, even an empty one, as "this
/// battle has guests" and then never starts, so no guests must be sent as no list.
pub(super) fn guests(ids: Option<Vec<u16>>) -> Option<Vec<u16>> {
    ids.filter(|ids| !ids.is_empty())
}

pub async fn all_infos(State(state): State<SharedState>) -> ApiResult {
    let resp = ResponseAllStageEventInfos {
        result: ok_result(),
        stage_latest_update_time: now_ms(),
        stage_event_datas: list(state.store.load_stage_events(DEFAULT_ACCOUNT)?),
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartStageBattle>,
) -> ApiResult {
    let party = heroes(&req.stage_event_party_info);
    let resp = ResponseStartStageBattle {
        stage_key: state.store.start_stage(DEFAULT_ACCOUNT, req.stage_event_table_id, party)?,
        result: ok_result(),
        stage_event_table_id: req.stage_event_table_id,
        stage_event_party_info: req.stage_event_party_info,
        set_hero_i_ds: guests(req.set_hero_i_ds),
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_battle(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEndStageBattle>) -> ApiResult {
    let goals = req.complete_goal_table_ids.unwrap_or_default();
    let end = state.store.end_stage(DEFAULT_ACCOUNT, req.stage_key, &goals)?;
    let resp = ResponseEndStageBattle {
        result: ok_result(),
        stage_latest_update_time: now_ms(),
        stage_event_data: Some(Box::new(end.stage)),
        clear_reward_event_i_ds: Some(end.opened),
        changed_contents_ticket_datas: list(end.tickets),
        event_reward_data: Some(Box::new(end.reward)),
        open_achievement_group_id: 0,
        achievement_open_time: 0,
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_daily(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartDailyStageBattle>,
) -> ApiResult {
    let (stage, place) = (req.stage_event_table_id, req.daily_stage_event_index);
    let party = heroes(&req.stage_event_party_info);
    let resp = ResponseStartDailyStageBattle {
        stage_key: state.store.start_daily_stage(DEFAULT_ACCOUNT, stage, place, party)?,
        result: ok_result(),
        stage_event_table_id: stage,
        stage_event_party_info: req.stage_event_party_info,
        set_hero_i_ds: guests(req.set_hero_i_ds),
        daily_stage_event_index: place,
        is_stage_reset: false,
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_daily(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndDailyStageBattle>,
) -> ApiResult {
    let goals = req.complete_goal_table_ids.unwrap_or_default();
    let end = state.store.end_daily_stage(DEFAULT_ACCOUNT, req.stage_key, &goals)?;
    let resp = ResponseEndDailyStageBattle {
        result: ok_result(),
        changed_contents_ticket_datas: list(end.tickets),
        event_reward_data: Some(Box::new(end.reward)),
        daily_stage_event_index: end.place,
        is_complete: 1,
        is_stage_reset: end.new_day,
    };
    Ok(msgpack_response(&resp))
}

pub async fn save_battle_info(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestSaveBattleInfo>,
) -> ApiResult {
    let battle = req.battle_info.ok_or_else(|| ApiError::BadRequest("the round is missing".into()))?;
    let info = battle.round_info.unwrap_or_default();
    state.store.save_round(DEFAULT_ACCOUNT, req.stage_key, req.crack_floor_number, battle.round, &info)?;
    let resp = ResponseSaveBattleInfo { result: ok_result(), stage_key: req.stage_key, round: battle.round };
    Ok(msgpack_response(&resp))
}

/// Saved rounds of a battle. The client reads the first one without a look at the number, so an empty list stops it.
pub(super) fn rounds(saved: Vec<BattleInfo>) -> List<BattleInfo> {
    if saved.is_empty() {
        None
    } else {
        list(saved)
    }
}

pub async fn get_battle_info(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGetBattleInfo>,
) -> ApiResult {
    let (saved, round_return_count) = state.store.saved_rounds(DEFAULT_ACCOUNT, req.stage_key)?;
    let resp = ResponseGetBattleInfo {
        result: ok_result(),
        stage_key: req.stage_key,
        battle_infos: rounds(saved),
        round_return_count,
    };
    Ok(msgpack_response(&resp))
}

pub async fn reset_play_info(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestResetPlayInfo>,
) -> ApiResult {
    state.store.drop_battle(DEFAULT_ACCOUNT, req.stage_key)?;
    Ok(msgpack_response(&ResponsePktBase { result: ok_result() }))
}

pub async fn battle_round_return(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBattleRoundReturn>,
) -> ApiResult {
    let (wealth, round_return_count) = state.store.return_to_round(DEFAULT_ACCOUNT, req.stage_key, req.round)?;
    let resp = ResponseBattleRoundReturn {
        result: ok_result(),
        result_wealth: Some(Box::new(wealth)),
        round: req.round,
        round_return_count,
    };
    Ok(msgpack_response(&resp))
}
