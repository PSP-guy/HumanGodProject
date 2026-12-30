//! Friendship, Whisper Chat (轻语聊), Whisper Plus (轻语Plus) & Tutorial routes:
//! - POST `/friendship/app-chatting-all-infos`
//! - POST `/friendship/start-app-chatting`
//! - POST `/friendship/end-app-chatting`
//! - POST `/friendship/end-event`
//! - POST `/friendship/present-item`
//! - POST `/friendship/app-board-all-infos`
//! - POST `/friendship/start-app-board`
//! - POST `/friendship/update-app-board_commentstep`
//! - POST `/friendship/update-app-board_favorite`

use axum::extract::State;

use hw_core::dto::{
    RequestEndAppChatting, RequestEndFriendshipEvent, RequestPresentItem, RequestStartAppBoard,
    RequestStartAppChatting, RequestUpdateAppBoardCommentStep, RequestUpdateAppBoardFavorite, ResponseAllAppBoardInfos,
    ResponseAllAppChattingInfos, ResponseEndAppChatting, ResponseEndFriendshipEvent, ResponsePresentItem,
    ResponseStartAppBoard, ResponseStartAppChatting, ResponseUpdateAppBoardCommentStep, ResponseUpdateAppBoardFavorite,
};
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::storage::chat_ops::EventSource;
use hw_core::storage::now_ms;

use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn app_chatting_all_infos(State(state): State<SharedState>) -> ApiResult {
    let rows =
        state.store.load_app_chattings(DEFAULT_ACCOUNT).map(|v| v.into_iter().map(|c| Some(Box::new(c))).collect())?;
    let resp = ResponseAllAppChattingInfos {
        result: ok_result(),
        app_chatting_latest_update_time: now_ms(),
        app_chatting_datas: Some(rows),
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_app_chatting(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartAppChatting>,
) -> ApiResult {
    let ids = req.app_chatting_table_ids.unwrap_or_default();
    let started = state
        .store
        .start_app_chattings(DEFAULT_ACCOUNT, &ids)
        .map(|v| v.into_iter().map(|c| Some(Box::new(c))).collect())?;
    let resp = ResponseStartAppChatting {
        result: ok_result(),
        app_chatting_latest_update_time: now_ms(),
        app_chatting_datas: Some(started),
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_app_chatting(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndAppChatting>,
) -> ApiResult {
    let selected = req.selected_chtting_ids.unwrap_or_default();
    let (data, friends) = state.store.end_app_chatting(DEFAULT_ACCOUNT, req.app_chatting_table_id, selected)?;
    let resp = ResponseEndAppChatting {
        result: ok_result(),
        app_chatting_latest_update_time: now_ms(),
        app_chatting_data: Some(Box::new(data)),
        hero_friendship_datas: Some(friends.into_iter().map(|f| Some(Box::new(f))).collect()),
    };
    Ok(msgpack_response(&resp))
}

pub async fn end_friendship_event(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEndFriendshipEvent>,
) -> ApiResult {
    // EFriendshipEventType
    let from = match req.event_type {
        1 => EventSource::Chat(req.event_table_id),
        2 => EventSource::Board(req.event_table_id),
        _ => return Err(anyhow::Error::from(GameError::WrongFriendshipEvent).into()),
    };
    let reward = state.store.end_friendship_event(DEFAULT_ACCOUNT, req.friendship_event_id, from)?;
    let resp = ResponseEndFriendshipEvent {
        result: ok_result(),
        friendship_event_id: req.friendship_event_id,
        event_type: req.event_type,
        event_table_id: req.event_table_id,
        event_latest_update_time: now_ms(),
        // The event is over, not only the chat.
        ret_state: 3,
        event_reward_data: Some(Box::new(reward)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn present_item(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestPresentItem>) -> ApiResult {
    let ts = now_ms();
    let (changed, score, skins) =
        state.store.present_item_to_hero(DEFAULT_ACCOUNT, req.hero_idx, req.item_idx, req.item_count)?;
    let resp = ResponsePresentItem {
        result: ok_result(),
        changed_item_data: Some(Box::new(changed)),
        hero_idx: req.hero_idx,
        ret_friendship: score,
        skin_table_ids: Some(skins),
        app_chatting_latest_update_time: ts,
        app_board_latest_update_time: ts,
        app_chatting_datas: Some(Vec::new()),
        app_board_datas: Some(Vec::new()),
    };
    Ok(msgpack_response(&resp))
}

pub async fn app_board_all_infos(State(state): State<SharedState>) -> ApiResult {
    let rows =
        state.store.load_app_boards(DEFAULT_ACCOUNT).map(|v| v.into_iter().map(|b| Some(Box::new(b))).collect())?;
    let resp = ResponseAllAppBoardInfos {
        result: ok_result(),
        app_board_latest_update_time: now_ms(),
        app_board_datas: Some(rows),
    };
    Ok(msgpack_response(&resp))
}

pub async fn start_app_board(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartAppBoard>,
) -> ApiResult {
    let ids = req.app_board_table_ids.unwrap_or_default();
    let started = state
        .store
        .start_app_boards(DEFAULT_ACCOUNT, &ids)
        .map(|v| v.into_iter().map(|b| Some(Box::new(b))).collect())?;
    let resp = ResponseStartAppBoard {
        result: ok_result(),
        app_board_latest_update_time: now_ms(),
        app_board_datas: Some(started),
    };
    Ok(msgpack_response(&resp))
}

pub async fn update_app_board_comment_step(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUpdateAppBoardCommentStep>,
) -> ApiResult {
    let (board, friend) = state.store.comment_on_board(
        DEFAULT_ACCOUNT,
        req.app_board_table_id,
        req.app_board_comment_group,
        req.app_board_comment_step,
    )?;
    let resp = ResponseUpdateAppBoardCommentStep {
        result: ok_result(),
        app_board_latest_update_time: now_ms(),
        app_board_data: Some(Box::new(board)),
        hero_friendship_data: friend.map(Box::new),
    };
    Ok(msgpack_response(&resp))
}

pub async fn update_app_board_favorite(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUpdateAppBoardFavorite>,
) -> ApiResult {
    let (board, friend) = state.store.like_board(DEFAULT_ACCOUNT, req.app_board_table_id)?;
    let resp = ResponseUpdateAppBoardFavorite {
        result: ok_result(),
        app_board_latest_update_time: now_ms(),
        app_board_data: Some(Box::new(board)),
        hero_friendship_data: friend.map(Box::new),
    };
    Ok(msgpack_response(&resp))
}
