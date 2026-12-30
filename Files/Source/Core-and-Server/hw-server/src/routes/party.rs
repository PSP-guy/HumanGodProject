//! Party routes. The rules are in `hw_core::storage::party_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    RequestActiveHerosParty, RequestDeleteHerosParty, RequestSetHerosParty, ResponseActiveHerosParty,
    ResponseDeleteHerosParty, ResponseSetHerosParty,
};
use hw_core::sanitizer::ok_result;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

/// Names equipment without a party when the protagonist takes it off.
pub async fn set_heros_party(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestSetHerosParty>,
) -> ApiResult {
    let parties = req.changed_hero_party_datas.into_iter().flatten().flatten().map(|p| *p).collect();
    let (parties, gear) = state.store.set_parties(DEFAULT_ACCOUNT, req.inheritance_idx, parties)?;
    let resp = ResponseSetHerosParty {
        result: ok_result(),
        changed_hero_party_datas: list(parties),
        update_inheritance_datas: list(gear),
    };
    Ok(msgpack_response(&resp))
}

pub async fn delete_heros_party(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDeleteHerosParty>,
) -> ApiResult {
    let (active_party_id, gear) = state.store.delete_party(DEFAULT_ACCOUNT, req.party_id)?;
    let resp = ResponseDeleteHerosParty { result: ok_result(), active_party_id, update_inheritance_datas: list(gear) };
    Ok(msgpack_response(&resp))
}

pub async fn active_heros_party(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestActiveHerosParty>,
) -> ApiResult {
    state.store.set_active_party(DEFAULT_ACCOUNT, req.req_active_party_id)?;
    let resp = ResponseActiveHerosParty { result: ok_result(), req_active_party_id: req.req_active_party_id };
    Ok(msgpack_response(&resp))
}
