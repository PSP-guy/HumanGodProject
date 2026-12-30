//! Weapon and stigma routes. The rules are in `hw_core::storage::gear_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    EquipInheritanceChangedHeroData, InheritanceChangeLockData, RequestDisassembleInheritance, RequestEquipInheritance,
    RequestInheritanceLock, RequestResetRandomOption, RequestSelectedRandomOption, RequestUpgradeInheritanceSkill,
    RequestUpgrageInheritance, ResponseDisassembleInheritance, ResponseEquipInheritance, ResponseInheritanceLock,
    ResponseResetRandomOption, ResponseSelectedRandomOption, ResponseUpgradeInheritance,
    ResponseUpgradeInheritanceSkill,
};
use hw_core::sanitizer::ok_result;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn equip_inheritance(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestEquipInheritance>,
) -> ApiResult {
    // A negative slot becomes one that does not exist.
    let orders = req.equip_inheritance_datas.into_iter().flatten().flatten();
    let orders: Vec<_> = orders.map(|e| (e.inheritance_idx, e.equip_slot as u8)).collect();
    let changed = state.store.equip_gear(DEFAULT_ACCOUNT, req.hero_idx, &orders)?;
    let resp = ResponseEquipInheritance {
        result: ok_result(),
        change_hero_data: Some(Box::new(EquipInheritanceChangedHeroData {
            hero_idx: req.hero_idx,
            inheritance_change_equip_datas: list(changed),
        })),
    };
    Ok(msgpack_response(&resp))
}

pub async fn inheritance_lock(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestInheritanceLock>,
) -> ApiResult {
    let is_lock = req.is_lock.min(1);
    state.store.set_gear_lock(DEFAULT_ACCOUNT, req.inheritance_idx, is_lock > 0)?;
    let resp = ResponseInheritanceLock {
        result: ok_result(),
        update_inheritance_lock_data: Some(Box::new(InheritanceChangeLockData {
            inheritance_idx: req.inheritance_idx,
            is_lock,
        })),
    };
    Ok(msgpack_response(&resp))
}

pub async fn upgrade_inheritance(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUpgrageInheritance>,
) -> ApiResult {
    let items = req.consume_item_count_datas.into_iter().flatten().flatten();
    let items: Vec<_> = items.map(|i| (i.item_idx, i.count)).collect();
    let (gear, changes) = state.store.upgrade_gear(DEFAULT_ACCOUNT, req.inheritance_idx, &items)?;
    let resp = ResponseUpgradeInheritance {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_datas: list(changes.items),
        inheritance_idx: gear.inheritance_idx,
        lv: gear.lv,
        exp: gear.exp,
    };
    Ok(msgpack_response(&resp))
}

pub async fn upgrade_inheritance_skill(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUpgradeInheritanceSkill>,
) -> ApiResult {
    let lv = state.store.upgrade_gear_skill(DEFAULT_ACCOUNT, req.inheritance_idx, req.consume_inheritance_idx)?;
    let resp = ResponseUpgradeInheritanceSkill {
        result: ok_result(),
        inheritance_idx: req.inheritance_idx,
        ret_inheritance_skill_lv: lv,
        consume_inheritance_idx: req.consume_inheritance_idx,
    };
    Ok(msgpack_response(&resp))
}

pub async fn reset_random_option(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestResetRandomOption>,
) -> ApiResult {
    let (paid, rolled) =
        state.store.reroll_option(DEFAULT_ACCOUNT, req.inheritance_idx, req.random_option_slot, req.item_idx)?;
    let resp = ResponseResetRandomOption {
        result: ok_result(),
        changed_item_data: Some(Box::new(paid)),
        inheritance_idx: rolled.inheritance_idx,
        random_option_slot: rolled.slot,
        random_option_id: rolled.stat,
        random_option_value: rolled.value,
    };
    Ok(msgpack_response(&resp))
}

pub async fn selected_random_option(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestSelectedRandomOption>,
) -> ApiResult {
    let option = state.store.decide_option(DEFAULT_ACCOUNT, req.is_change)?;
    let resp = ResponseSelectedRandomOption {
        result: ok_result(),
        inheritance_idx: option.inheritance_idx,
        random_option_slot: option.slot,
        random_option_id: option.stat,
        random_option_value: option.value,
    };
    Ok(msgpack_response(&resp))
}

pub async fn disassemble_inheritance(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDisassembleInheritance>,
) -> ApiResult {
    let (gone, changes) = state.store.disassemble_gear(DEFAULT_ACCOUNT, &req.inheritance_idxs.unwrap_or_default())?;
    let resp = ResponseDisassembleInheritance {
        result: ok_result(),
        changed_item_datas: list(changes.items),
        inheritance_idxs: Some(gone),
    };
    Ok(msgpack_response(&resp))
}
