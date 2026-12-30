//! Missions, achievements and season passes.
//! The rules are in `hw_core::storage::{mission_ops, pass_ops}`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::sanitizer::ok_result;
use hw_core::storage::ledger::Changes;
use hw_core::storage::mission_ops::MissionPaid;
use hw_core::storage::reward_ops::taken;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

/// `None` while the client still shows the missions of an older day. The answer then says so and carries the news.
fn claim_mission(state: &SharedState, weekly: bool, id: u16) -> anyhow::Result<Option<MissionPaid>> {
    if state.told.is_outdated(weekly) {
        return Ok(None);
    }
    state.store.claim_mission(DEFAULT_ACCOUNT, weekly, id).map(Some)
}

fn shown(paid: Option<MissionPaid>) -> (u8, Option<Vec<Option<Box<SeasonPassPointData>>>>) {
    let (points, passes) = paid.map(|p| (p.points, p.passes)).unwrap_or_default();
    (points.min(u8::MAX.into()) as u8, list(passes))
}

pub async fn daily_mission_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDailyMissionReward>,
) -> ApiResult {
    let paid = claim_mission(&state, false, req.req_daily_mission_table_id)?;
    let is_daily_reset = paid.is_none();
    let (reward_point, changed_season_pass_point_info) = shown(paid);
    Ok(msgpack_response(&ResponseDailyMissionReward {
        result: ok_result(),
        req_daily_mission_table_id: req.req_daily_mission_table_id,
        reward_point,
        changed_season_pass_point_info,
        is_daily_reset,
    }))
}

pub async fn weekly_mission_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWeeklyMissionReward>,
) -> ApiResult {
    let paid = claim_mission(&state, true, req.req_weekly_mission_table_id)?;
    let is_weekly_reset = paid.is_none();
    let (reward_point, changed_season_pass_point_info) = shown(paid);
    Ok(msgpack_response(&ResponseWeeklyMissionReward {
        result: ok_result(),
        req_weekly_mission_table_id: req.req_weekly_mission_table_id,
        reward_point,
        changed_season_pass_point_info,
        is_weekly_reset,
    }))
}

pub async fn daily_point_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDailyMissionPointReward>,
) -> ApiResult {
    let is_daily_reset = state.told.is_outdated(false);
    let points = req.req_daily_mission_point_sum;
    let got =
        if is_daily_reset { nothing(&state)? } else { state.store.claim_points(DEFAULT_ACCOUNT, false, points)? };
    Ok(msgpack_response(&ResponseDailyMissionPointReward {
        result: ok_result(),
        req_daily_mission_point_sum: points,
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        is_daily_reset,
    }))
}

pub async fn weekly_point_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWeeklyMissionPointReward>,
) -> ApiResult {
    let is_weekly_reset = state.told.is_outdated(true);
    let points = req.req_weekly_mission_point_sum;
    let got =
        if is_weekly_reset { nothing(&state)? } else { state.store.claim_points(DEFAULT_ACCOUNT, true, points)? };
    Ok(msgpack_response(&ResponseWeeklyMissionPointReward {
        result: ok_result(),
        req_weekly_mission_point_sum: points,
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        is_weekly_reset,
    }))
}

pub(super) fn nothing(state: &SharedState) -> anyhow::Result<Changes> {
    Ok(Changes { wealth: state.store.current_wealth(DEFAULT_ACCOUNT)?, ..Default::default() })
}

pub async fn growth_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGrowthMissionReward>,
) -> ApiResult {
    let (board, cell) = (req.growth_mission_table_id, req.growth_mission_list_table_id);
    let got = state.store.claim_growth_cell(DEFAULT_ACCOUNT, board, cell)?;
    Ok(msgpack_response(&ResponseGrowthMissionReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        growth_mission_table_id: board,
        growth_mission_list_table_id: cell,
    }))
}

pub async fn growth_line_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGrowthMissionLineReward>,
) -> ApiResult {
    let (board, line) = (req.growth_mission_table_id, req.growth_mission_line_table_id);
    let got = state.store.claim_growth_line(DEFAULT_ACCOUNT, board, line)?;
    Ok(msgpack_response(&ResponseGrowthMissionLineReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.wealth)),
        changed_item_datas: list(got.items),
        growth_mission_table_id: board,
        growth_mission_line_table_id: line,
    }))
}

pub async fn achievement_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestAchievementReward>,
) -> ApiResult {
    let wanted: Vec<_> = req.achievement_reward_datas.into_iter().flatten().flatten().map(|w| *w).collect();
    let (paid, wealth) = state.store.claim_achievements(DEFAULT_ACCOUNT, &wanted)?;
    Ok(msgpack_response(&ResponseAchievementReward {
        result: ok_result(),
        achievement_reward_datas: list(paid),
        result_wealth: Some(Box::new(wealth)),
    }))
}

pub async fn beginner_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBeginnerAchievementReward>,
) -> ApiResult {
    let (id, step) = (req.achievement_table_id, req.reward_level);
    let paid = state.store.claim_beginner(DEFAULT_ACCOUNT, req.achievement_group_id, id, step)?;
    let (open_achievement_group_id, achievement_open_time) = paid.opened.unwrap_or_default();
    Ok(msgpack_response(&ResponseBeginnerAchievementReward {
        result: ok_result(),
        achievement_table_id: id,
        reward_level: step,
        is_ac_beginner_arch: paid.all_done.into(),
        open_achievement_group_id,
        achievement_open_time,
        result_wealth: Some(Box::new(paid.changes.wealth)),
        changed_item_datas: list(paid.changes.items),
        take_inheritance_datas: list(paid.changes.weapons.into_iter().map(taken).collect()),
    }))
}

pub async fn season_pass_infos(State(state): State<SharedState>) -> ApiResult {
    let season_pass_datas = list(state.store.season_passes(DEFAULT_ACCOUNT)?);
    Ok(msgpack_response(&ResponseSeasonPassInfo { result: ok_result(), season_pass_datas }))
}

pub async fn season_pass_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestSeasonPassReward>,
) -> ApiResult {
    let paid = req.is_premium_seasona_pass_reward;
    let got = state.store.claim_pass(DEFAULT_ACCOUNT, req.season_id, paid)?;
    Ok(msgpack_response(&ResponseSeasonPassReward {
        result: ok_result(),
        result_wealth: Some(Box::new(got.changes.wealth)),
        changed_item_datas: list(got.changes.items),
        hero_datas: list(got.changes.heroes),
        is_require_reload: false,
        season_id: req.season_id,
        is_premium_seasona_pass_reward: paid,
        point: got.points,
        season_pass_reward_lv: got.level,
        add_lobby_table_ids: Some(got.changes.lobbies),
    }))
}

pub async fn buy_season_pass_levels(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuySeasonPassPoint>,
) -> ApiResult {
    let (paid, now) = state.store.buy_pass_levels(DEFAULT_ACCOUNT, req.season_id, req.buy_cnt)?;
    Ok(msgpack_response(&ResponseBuySeasonPassPoint {
        result: ok_result(),
        result_wealth: Some(Box::new(paid.wealth)),
        is_require_reload: false,
        season_id: req.season_id,
        ret_default_point: now.season_pass_default_point,
        ret_premium_point: now.season_pass_premium_point,
    }))
}
