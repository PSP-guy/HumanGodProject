//! Dungeons. The rules are in `hw_core::storage::dungeon_ops`.

use axum::extract::State;

use hw_core::dto::{
    DungeonHeroData, RequestDungeonEndBattle, RequestDungeonInteractObject, RequestDungeonStartBattle,
    RequestEndDungeon, RequestStartDungeon, ResponseDungeonEndBattle, ResponseDungeonInteractObject,
    ResponseDungeonStartBattle, ResponseEndDungeon, ResponseStartDungeon,
};
use hw_core::sanitizer::ok_result;

use super::shop::{list, List};
use super::stage::rounds;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

/// Pairs of hero and health.
fn health(heroes: List<DungeonHeroData>) -> Vec<(i64, i32)> {
    heroes.into_iter().flatten().flatten().map(|h| (h.hero_idx, h.hp)).collect()
}

/// A key means that the client continues a visit.
pub async fn start(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestStartDungeon>) -> ApiResult {
    let start = if req.dungeon_key != 0 {
        state.store.continue_dungeon(DEFAULT_ACCOUNT, req.dungeon_key)?
    } else {
        let heroes = health(req.dungeon_party_data.and_then(|p| p.dungeon_hero_datas));
        state.store.enter_dungeon(DEFAULT_ACCOUNT, req.dungeon_table_id, &heroes)?
    };
    let resp = ResponseStartDungeon {
        result: ok_result(),
        dungeon_play_info_data: Some(Box::new(start.play)),
        dungeon_object_datas: list(start.objects),
        battle_infos: rounds(start.rounds),
    };
    Ok(msgpack_response(&resp))
}

pub async fn interact(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDungeonInteractObject>,
) -> ApiResult {
    let (key, object) = (req.dungeon_key, req.dungeon_object_table_id);
    let used = state.store.use_dungeon_object(DEFAULT_ACCOUNT, key, object, req.req_gimmick_object_status)?;
    let resp = ResponseDungeonInteractObject {
        result: ok_result(),
        result_wealth: used.reward.result_wealth,
        changed_item_datas: used.reward.changed_item_datas,
        take_inheritance_datas: used.reward.take_inheritance_datas,
        app_chatting_latest_update_time: used.reward.app_chatting_latest_update_time,
        app_board_latest_update_time: used.reward.app_board_latest_update_time,
        add_app_chatting_datas: used.reward.add_app_chatting_datas,
        add_app_board_datas: used.reward.add_app_board_datas,
        dungeon_play_info_data: Some(Box::new(used.play)),
        dungeon_object_table_id: object,
        dungeon_object_status: used.status,
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_battle(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDungeonStartBattle>,
) -> ApiResult {
    let play = state.store.start_dungeon_battle(DEFAULT_ACCOUNT, req.dungeon_key, req.dungeon_object_table_id)?;
    let resp = ResponseDungeonStartBattle { result: ok_result(), dungeon_play_info_data: Some(Box::new(play)) };
    Ok(msgpack_response(&resp))
}

pub async fn end_battle(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestDungeonEndBattle>) -> ApiResult {
    let (key, object) = (req.dungeon_key, req.dungeon_object_table_id);
    let heroes = health(req.dungeon_hero_datas);
    let (play, status) = state.store.end_dungeon_battle(DEFAULT_ACCOUNT, key, object, &heroes)?;
    let resp = ResponseDungeonEndBattle {
        result: ok_result(),
        dungeon_play_info_data: Some(Box::new(play)),
        dungeon_object_table_id: object,
        dungeon_object_status: status,
    };
    Ok(msgpack_response(&resp))
}

pub async fn end(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEndDungeon>) -> ApiResult {
    let end = state.store.end_dungeon(DEFAULT_ACCOUNT, req.dungeon_key)?;
    let resp = ResponseEndDungeon {
        result: ok_result(),
        event_reward_data: Some(Box::new(end.reward)),
        clear_reward_event_i_ds: Some(end.opened),
        is_clear: end.is_clear,
        is_all_clear: end.is_all_clear,
        open_achievement_group_id: 0,
        achievement_open_time: 0,
    };
    Ok(msgpack_response(&resp))
}
