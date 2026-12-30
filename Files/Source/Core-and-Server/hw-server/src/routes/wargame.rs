//! Total assault. The rules are in `hw_core::storage::wargame_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::*;
use hw_core::sanitizer::ok_result;

use super::shop::{accessory_time, list};
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn start(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestStartWarGame>) -> ApiResult {
    let regions = state.store.start_war(DEFAULT_ACCOUNT, req.war_game_table_id, req.difficulty, req.is_give_up)?;
    Ok(msgpack_response(&ResponseStartWarGame {
        result: ok_result(),
        war_game_table_id: req.war_game_table_id,
        difficulty: req.difficulty,
        war_game_region_datas: list(regions),
    }))
}

pub async fn select_region(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWarGameSelectRegion>,
) -> ApiResult {
    let board =
        state.store.select_region(DEFAULT_ACCOUNT, req.war_game_table_id, req.region_table_id, req.is_give_up)?;
    Ok(msgpack_response(&ResponseWarGameSelectRegion {
        result: ok_result(),
        war_game_play_node_data: Some(Box::new(board.play)),
        war_game_hero_datas: list(board.heroes),
        war_game_node_object_datas: list(board.nodes),
        war_game_divinity_datas: list(board.divinities),
        war_game_party_datas: list(board.parties),
        war_game_enemy_party_datas: list(board.enemies),
    }))
}

pub async fn update(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWarGameUpdateSimulation>,
) -> ApiResult {
    let (board, used) = state.store.update_board(
        DEFAULT_ACCOUNT,
        req.war_game_table_id,
        req.req_divinity_table_id,
        req.war_game_party_data.map(|party| *party),
        req.war_game_all_save_data,
    )?;
    Ok(msgpack_response(&ResponseWarGameUpdateSimulation {
        result: ok_result(),
        play_node_update_time: board.play.update_time,
        divine_point: board.play.player_divine_point,
        war_game_divinity_data: used.map(Box::new),
        war_game_hero_datas: list(board.heroes),
    }))
}

pub async fn change_turn(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWarGameChangeTurn>,
) -> ApiResult {
    let turn = state.store.change_turn(
        DEFAULT_ACCOUNT,
        req.war_game_table_id,
        req.war_game_play_state.into(),
        req.enemy_turn_data,
        req.war_game_all_save_data,
    )?;
    let play = turn.board.play;
    Ok(msgpack_response(&ResponseWarGameChangeTurn {
        result: ok_result(),
        play_node_update_time: play.update_time,
        is_end_region: turn.end.is_some(),
        war_game_end_reward_data: turn.end.map(Box::new),
        now_phase_count: play.now_phase_count,
        random_seed: play.random_seed,
        divine_point: play.player_divine_point,
        cur_enemy_used_required_turn_data: some_turn(play.cur_enemy_used_required_turn_data),
        pre_enemy_announce_turn_data: some_turn(play.pre_enemy_announce_turn_data),
        war_game_hero_datas: list(turn.board.heroes),
    }))
}

/// The client keeps its old data for null, so "nothing" has to be an empty turn.
fn some_turn(turn: Option<Box<WarGameEnemyTurnData>>) -> Option<Box<WarGameEnemyTurnData>> {
    Some(turn.unwrap_or_else(|| {
        Box::new(WarGameEnemyTurnData { war_game_enemy_simulation_datas: Some(Vec::new()), ..Default::default() })
    }))
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartWarGameStageBattle>,
) -> ApiResult {
    let (stage_key, board) = state.store.start_war_battle(
        DEFAULT_ACCOUNT,
        req.war_game_table_id,
        req.node_table_id,
        req.war_game_party_data.map(|party| *party),
        req.war_game_all_save_data,
    )?;
    Ok(msgpack_response(&ResponseStartWarGameStageBattle {
        result: ok_result(),
        stage_key,
        play_node_update_time: board.play.update_time,
        divine_point: board.play.player_divine_point,
        cur_enemy_used_required_turn_data: some_turn(board.play.cur_enemy_used_required_turn_data),
        pre_enemy_announce_turn_data: some_turn(board.play.pre_enemy_announce_turn_data),
        war_game_hero_datas: list(board.heroes),
    }))
}

pub async fn end_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndWarGameStageBattle>,
) -> ApiResult {
    let turn = state.store.end_war_battle(
        DEFAULT_ACCOUNT,
        req.stage_key,
        req.enemy_boss_hp,
        req.war_game_party_data.map(|party| *party),
        req.war_game_enemy_party_data.map(|enemy| *enemy),
        req.enemy_turn_data,
    )?;
    Ok(msgpack_response(&ResponseEndWarGameStageBattle {
        result: ok_result(),
        play_node_update_time: turn.board.play.update_time,
        war_game_node_object_data: None,
        war_game_hero_datas: list(turn.board.heroes),
        war_game_end_reward_data: turn.end.map(Box::new),
    }))
}

pub async fn progress_reward(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestWarGameGetProgressReward>,
) -> ApiResult {
    let got = state.store.claim_war(DEFAULT_ACCOUNT, req.war_game_table_id, req.req_reward_level)?;
    Ok(msgpack_response(&ResponseWarGameGetProgressReward {
        result: ok_result(),
        reward_level: req.req_reward_level,
        result_wealth: Some(Box::new(got.wealth)),
        update_item_datas: list(got.items),
        update_inheritance_datas: list(got.weapons),
        add_hero_datas: list(got.heroes),
        hero_accessory_latest_update_time: accessory_time(!got.accessories.is_empty()),
        update_hero_accessory_datas: list(got.accessories),
    }))
}
