//! Live events. The rules are in `hw_core::storage::event_ops`; this file only speaks the protocol.
//! In the protocol the challenge is called SB, the defence battles DW and the number of a round start group.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::shop_tables::signed_count;
use hw_core::storage::event_ops::ChallengeStage;

use super::mission::nothing;
use super::shop::{accessory_time, list};
use super::stage::{guests, heroes};
use crate::api::{ApiError, ApiResult, Msgpack};
use crate::{event_pages, msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn infos(State(state): State<SharedState>) -> ApiResult {
    let event = state.store.event_state(DEFAULT_ACCOUNT)?;
    let is_running = event.id != 0;
    // The first events had no daily missions. Points for them would stop the client from loading the rest.
    let has_daily = !event.daily.is_empty();
    let step = |n| event.points.has_step(n).into();
    let points = LiveEventDailyMissionRewardData {
        live_event_table_id: event.id,
        reward_point: event.points.points.min(u8::MAX.into()) as u8,
        is_reward_step1: step(0),
        is_reward_step2: step(1),
        is_reward_step3: step(2),
        is_reward_step4: step(3),
        is_reward_step5: step(4),
        is_reward_step6: step(5),
    };
    Ok(msgpack_response(&ResponseLiveEventInfos {
        result: ok_result(),
        live_event_id: event.id,
        live_event_achievement_datas: list(event.achievements),
        live_event_stage_event_datas: list(event.stages),
        live_event_season_pass_datas: list(event.pass.into_iter().collect()),
        live_event_attendance_reward_datas: list(is_running.then_some(event.attendance).into_iter().collect()),
        live_event_shop_info: list(event.shops),
        live_event_sb_datas: list(event.challenge.into_iter().collect()),
        live_event_sb_stage_event_datas: list(event.challenge_stages),
        live_event_daily_mission_datas: list(event.daily),
        live_event_daily_mission_reward_datas: list(has_daily.then_some(points).into_iter().collect()),
        live_event_dw_datas: list(event.defence.into_iter().collect()),
        live_event_dw_stage_event_datas: list(event.defence_stages),
    }))
}

/// The dates hw-patch has to change in the tables of the client; empty for the original calendar.
pub async fn dates(State(state): State<SharedState>) -> Result<String, ApiError> {
    let dates = state.store.event_dates(DEFAULT_ACCOUNT)?;
    Ok(event_pages::add_folder(dates, state.event_pages.as_ref(), state.game_dir()))
}

pub async fn pass_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventSeasonPassReward>,
) -> ApiResult {
    let paid = req.is_premium_seasona_pass_reward;
    let got = state.store.claim_event_pass(DEFAULT_ACCOUNT, req.live_event_id, paid)?;
    Ok(msgpack_response(&ResponseLiveEventSeasonPassReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.changes.wealth)),
        changed_item_datas: list(got.changes.items),
        hero_datas: list(got.changes.heroes),
        is_premium_seasona_pass_reward: paid,
        point: got.points,
        season_pass_reward_lv: got.level,
        add_lobby_table_ids: Some(got.changes.lobbies),
    }))
}

pub async fn buy_pass_levels(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuyLiveEventSeasonPassPoint>,
) -> ApiResult {
    let (paid, now) = state.store.buy_event_pass_levels(DEFAULT_ACCOUNT, req.live_event_id, req.buy_cnt)?;
    Ok(msgpack_response(&ResponseBuyLiveEventSeasonPassPoint {
        result: ok_result(),
        result_wealth: Some(Box::new(paid.wealth)),
        live_event_id: req.live_event_id,
        ret_default_point: now[0],
        ret_premium_point: now[1],
    }))
}

/// Shops that can be refreshed: only a draft of an event has one.
pub async fn event_over() -> ApiResult {
    Err(anyhow::Error::from(GameError::EventOver).into())
}

/// The lobby attendance of the first events. It ended in 2024 and has no successor.
pub async fn attendance_over() -> ApiResult {
    Err(anyhow::Error::from(GameError::AttendanceOver).into())
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartLiveEventStageBattle>,
) -> ApiResult {
    let (event, stage) = (req.live_event_table_id, req.stage_event_table_id);
    let party = heroes(&req.stage_event_party_info);
    Ok(msgpack_response(&ResponseStartLiveEventStageBattle {
        stage_key: state.store.start_event_stage(DEFAULT_ACCOUNT, event, stage, party)?,
        result: ok_result(),
        live_event_table_id: event,
        stage_event_table_id: stage,
        stage_event_party_info: req.stage_event_party_info,
        set_hero_i_ds: guests(req.set_hero_i_ds),
    }))
}

pub async fn end_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndLiveEventStageBattle>,
) -> ApiResult {
    let goals = req.complete_goal_table_ids.unwrap_or_default();
    let end = state.store.end_event_stage(DEFAULT_ACCOUNT, req.stage_key, &goals)?;
    Ok(msgpack_response(&ResponseEndLiveEventStageBattle {
        result: ok_result(),
        live_event_stage_event_data: Some(Box::new(end.stage)),
        clear_reward_event_i_ds: Some(end.opened),
        changed_contents_ticket_datas: list(end.tickets),
        event_reward_data: Some(Box::new(end.reward)),
    }))
}

pub async fn sweep(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventStageBattleClear>,
) -> ApiResult {
    let party = heroes(&req.stage_event_party_info);
    let (reward, tickets) =
        state.store.sweep_event_stage(DEFAULT_ACCOUNT, req.live_event_table_id, req.stage_event_table_id, party)?;
    Ok(msgpack_response(&ResponseEndLiveEventStageBattleClear {
        result: ok_result(),
        changed_contents_ticket_datas: list(tickets),
        event_reward_data: Some(Box::new(reward)),
    }))
}

pub async fn buy(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestBuyLiveEventShopItem>) -> ApiResult {
    let (sold, bought) = state.store.buy_event_offer(
        DEFAULT_ACCOUNT,
        req.live_event_table_id,
        req.event_shop_table_id,
        req.slot_idx,
        req.buy_cnt,
    )?;
    Ok(msgpack_response(&ResponseBuyLiveEventShopItem {
        result: ok_result(),
        is_reset: false,
        result_wealth: Some(Box::new(sold.wealth)),
        update_item_datas: list(sold.items),
        update_inheritance_datas: list(sold.weapons),
        update_ticket_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: accessory_time(!sold.accessories.is_empty()),
        update_hero_accessory_datas: list(sold.accessories),
        add_lobby_table_id: sold.lobbies.first().copied().unwrap_or(0),
        update_buy_cnt: signed_count(bought),
    }))
}

/// While the client still shows the missions of an older day, the answer says so and carries the news.
pub async fn daily_mission(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventDailyMissionReward>,
) -> ApiResult {
    let (event, mission) = (req.live_event_table_id, req.req_daily_mission_table_id);
    let is_daily_reset = state.told.is_outdated(false);
    let (points, pass) =
        if is_daily_reset { (0, None) } else { state.store.claim_event_mission(DEFAULT_ACCOUNT, event, mission)? };
    Ok(msgpack_response(&ResponseLiveEventDailyMissionReward {
        result: ok_result(),
        live_event_table_id: event,
        req_daily_mission_table_id: mission,
        reward_point: points.min(u8::MAX.into()) as u8,
        changed_event_season_pass_point_info: list(pass.into_iter().collect()),
        is_daily_reset,
    }))
}

pub async fn daily_points(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventDailyMissionPointReward>,
) -> ApiResult {
    let (event, points) = (req.live_event_table_id, req.req_daily_mission_point_sum);
    let is_daily_reset = state.told.is_outdated(false);
    let got = if is_daily_reset {
        nothing(&state)?
    } else {
        state.store.claim_event_points(DEFAULT_ACCOUNT, event, points)?
    };
    Ok(msgpack_response(&ResponseLiveEventDailyMissionPointReward {
        result: ok_result(),
        live_event_table_id: event,
        req_daily_mission_point_sum: points,
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        is_daily_reset,
    }))
}

pub async fn achievements(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventAchievementReward>,
) -> ApiResult {
    let wanted: Vec<_> =
        req.live_event_achievement_reward_datas.unwrap_or_default().into_iter().flatten().map(|w| *w).collect();
    let (paid, got) = state.store.claim_event_achievements(DEFAULT_ACCOUNT, req.live_event_table_id, &wanted)?;
    Ok(msgpack_response(&ResponseLiveEventAchievementReward {
        result: ok_result(),
        live_event_table_id: req.live_event_table_id,
        live_event_achievement_reward_datas: list(paid),
        changed_item_datas: list(got.items),
    }))
}

pub async fn attendance(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventAttendanceReward>,
) -> ApiResult {
    let got = state.store.claim_event_attendance(DEFAULT_ACCOUNT, req.live_event_table_id, req.reward_cnt)?;
    Ok(msgpack_response(&ResponseLiveEventAttendanceReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.wealth)),
        reward_item_datas: list(got.items),
        get_reward_cnt: req.reward_cnt,
    }))
}

pub async fn start_challenge(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartLiveEventSBStageBattle>,
) -> ApiResult {
    let at = ChallengeStage {
        event: req.live_event_table_id,
        round: req.start_group_idx,
        stage: req.stage_event_table_id,
        difficulty: req.stage_event_difficulty,
    };
    let party: Vec<_> = req.hero_datas.iter().flatten().flatten().map(|h| (h.hero_idx, h.position_idx)).collect();
    let key = state.store.start_challenge(DEFAULT_ACCOUNT, at, req.protect_target_slot_idx, &party)?;
    Ok(msgpack_response(&ResponseStartLiveEventSBStageBattle {
        result: ok_result(),
        is_reset: key.is_none(),
        stage_key: key.unwrap_or(0),
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_event_table_id: at.stage,
        stage_event_difficulty: at.difficulty,
        protect_target_slot_idx: req.protect_target_slot_idx,
        hero_datas: req.hero_datas,
    }))
}

pub async fn end_challenge(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndLiveEventSBStageBattle>,
) -> ApiResult {
    let (at, end) = state.store.end_challenge(DEFAULT_ACCOUNT, req.stage_key, req.is_complete)?;
    let mut resp = ResponseEndLiveEventSBStageBattle {
        result: ok_result(),
        is_reset: end.is_none(),
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_event_table_id: at.stage,
        stage_event_difficulty: at.difficulty,
        hero_datas: Some(Vec::new()),
        ..Default::default()
    };
    if let Some(end) = end {
        resp.result_max_point = end.points.max;
        resp.result_now_point = end.points.now;
        resp.stage_event_difficulty = end.record.stage_difficulty;
        resp.protect_target_slot_idx = end.record.protect_target_slot_idx;
        resp.hero_datas = end.record.hero_datas;
    }
    Ok(msgpack_response(&resp))
}

pub async fn reset_challenge(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestResetLiveEventSBStageData>,
) -> ApiResult {
    let (event, round, stage) = (req.live_event_table_id, req.start_group_idx, req.stage_event_table_id);
    let points = state.store.reset_challenge(DEFAULT_ACCOUNT, event, round, stage)?;
    Ok(msgpack_response(&ResponseResetLiveEventSBStageData {
        result: ok_result(),
        is_reset: points.is_none(),
        live_event_table_id: event,
        start_group_idx: round,
        stage_event_table_id: stage,
        result_now_point: points.map_or(0, |p| p.now),
    }))
}

pub async fn challenge_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventSBReward>,
) -> ApiResult {
    let (event, round, level) = (req.live_event_table_id, req.start_group_idx, req.req_reward_level);
    let got = state.store.claim_challenge(DEFAULT_ACCOUNT, event, round, level)?;
    let is_reset = got.is_none();
    let got = got.map_or_else(|| nothing(&state), Ok)?;
    Ok(msgpack_response(&ResponseLiveEventSBReward {
        result: ok_result(),
        is_reset,
        start_group_idx: round,
        reward_level: level,
        result_wealth: Some(Box::new(got.wealth)),
        update_item_datas: list(got.items),
        update_inheritance_datas: list(got.weapons),
        add_hero_datas: list(got.heroes),
        hero_accessory_latest_update_time: accessory_time(!got.accessories.is_empty()),
        update_hero_accessory_datas: list(got.accessories),
    }))
}

pub async fn start_defence(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartLiveEventDWStageBattle>,
) -> ApiResult {
    let at = ChallengeStage {
        event: req.live_event_table_id,
        round: req.start_group_idx,
        stage: req.stage_group_key,
        difficulty: req.stage_event_difficulty,
    };
    let key = state.store.start_defence(DEFAULT_ACCOUNT, at, heroes(&req.stage_event_party_info))?;
    Ok(msgpack_response(&ResponseStartLiveEventDWStageBattle {
        result: ok_result(),
        is_reset: key.is_none(),
        stage_key: key.unwrap_or(0),
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_table_id: req.stage_table_id,
        stage_group_key: at.stage,
        stage_event_difficulty: at.difficulty,
        stage_event_party_info: req.stage_event_party_info,
        set_hero_i_ds: guests(req.set_hero_i_ds),
    }))
}

pub async fn end_defence(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndLiveEventDWStageBattle>,
) -> ApiResult {
    let goals = req.complete_goal_table_ids.unwrap_or_default();
    let (at, end) = state.store.end_defence(DEFAULT_ACCOUNT, req.stage_key, &goals)?;
    let is_reset = end.is_none();
    let (stage, reward) = end.map(|e| (e.stage, e.reward)).unzip();
    Ok(msgpack_response(&ResponseEndLiveEventDWStageBattle {
        result: ok_result(),
        is_reset,
        live_event_dw_stage_event_datas: list(stage.into_iter().collect()),
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_group_key: at.stage,
        event_reward_data: Some(Box::new(reward.unwrap_or_default())),
    }))
}

pub async fn defence_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestLiveEventDWReward>,
) -> ApiResult {
    let (event, round, level) = (req.live_event_table_id, req.start_group_idx, req.req_reward_level);
    let got = state.store.claim_defence(DEFAULT_ACCOUNT, event, round, level)?;
    let is_reset = got.is_none();
    let got = got.map_or_else(|| nothing(&state), Ok)?;
    Ok(msgpack_response(&ResponseLiveEventDWReward {
        result: ok_result(),
        is_reset,
        start_group_idx: round,
        reward_level: level,
        result_wealth: Some(Box::new(got.wealth)),
        update_item_datas: list(got.items),
        update_inheritance_datas: list(got.weapons),
        add_hero_datas: list(got.heroes),
        update_hero_accessory_datas: list(got.accessories.clone()),
        hero_accessory_latest_update_time: accessory_time(!got.accessories.is_empty()),
    }))
}
