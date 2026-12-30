//! Hero routes. The rules are in `hw_core::storage`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    ChangeHeroClassGradeData, HeroAccessorySlotChangeData, HeroChangeLockData, HeroData, HeroInstanceData,
    RequestActiveWeaponSkinSlot, RequestChangeBodySize, RequestChangeDemiGod, RequestClassAdvancement,
    RequestDeleteHeroTrait, RequestDemiGodResetSkill, RequestDemiGodSelectSkill, RequestEquipSkin,
    RequestGodRoadUpgradeLevel, RequestHeroAccessoryChangeEquipData, RequestMercenaryLock, RequestMercenaryRetire,
    RequestRaiseRarity, RequestSkillLevelUp, RequestStartHeroDoubleBodySecretRoom, RequestStartHeroSecretRoom,
    RequestTransferHeroTrait, ResponseActiveWeaponSkinSlot, ResponseChangeBodySize, ResponseChangeDemiGod,
    ResponseClassAdvancement, ResponseDeleteHeroTrait, ResponseDemiGodResetSkill, ResponseDemiGodSelectSkill,
    ResponseEquipSkin, ResponseGodRoadResetLevel, ResponseGodRoadUpgradeLevel, ResponseHeroAccessoryChangeEquipData,
    ResponseMercenaryLock, ResponseMercenaryRetire, ResponseRaiseRarity, ResponseSkillLevelUp,
    ResponseStartHeroDoubleBodySecretRoom, ResponseStartHeroSecretRoom, ResponseTransferHeroTrait,
    TraitTransferChangedTraitInventoryData,
};
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

fn class_data(hero: HeroData) -> Option<Box<ChangeHeroClassGradeData>> {
    Some(Box::new(ChangeHeroClassGradeData {
        hero_idx: hero.hero_idx,
        rarity_level: hero.rarity_level,
        class_grade: hero.class_grade,
        selected_class_types: hero.selected_class_types,
        hero_capability_data: hero.hero_capability_data,
    }))
}

pub async fn mercenary_lock(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestMercenaryLock>,
) -> ApiResult {
    let is_lock = req.is_lock.min(1);
    state.store.set_hero_lock(DEFAULT_ACCOUNT, req.hero_idx, is_lock > 0)?;
    let resp = ResponseMercenaryLock {
        result: ok_result(),
        update_hero_lock_data: Some(Box::new(HeroChangeLockData { hero_idx: req.hero_idx, is_lock })),
    };
    Ok(msgpack_response(&resp))
}

pub async fn mercenary_retire(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestMercenaryRetire>,
) -> ApiResult {
    let retired = state.store.retire_heroes(DEFAULT_ACCOUNT, &req.hero_idxs.unwrap_or_default())?;
    let resp = ResponseMercenaryRetire {
        result: ok_result(),
        result_wealth: Some(Box::new(retired.changes.wealth)),
        update_party_datas: list(retired.parties),
        update_item_datas: list(retired.changes.items),
        update_inheritance_datas: list(retired.gear),
    };
    Ok(msgpack_response(&resp))
}

pub async fn equip_skin(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestEquipSkin>) -> ApiResult {
    state.store.equip_skin(DEFAULT_ACCOUNT, req.hero_idx, req.skin_table_id)?;
    let resp = ResponseEquipSkin { result: ok_result(), hero_idx: req.hero_idx, ret_skin_table_id: req.skin_table_id };
    Ok(msgpack_response(&resp))
}

pub async fn change_body_size(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestChangeBodySize>,
) -> ApiResult {
    state.store.change_body_size(DEFAULT_ACCOUNT, req.hero_idx, req.skin_table_id, req.body_size)?;
    let resp = ResponseChangeBodySize { result: ok_result(), hero_idx: req.hero_idx, ret_body_size: req.body_size };
    Ok(msgpack_response(&resp))
}

pub async fn change_accessory(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestHeroAccessoryChangeEquipData>,
) -> ApiResult {
    let change = req.hero_accessory_slot_change_data.map(|c| *c).unwrap_or_default();
    let (Some(who), Some(slot)) = (change.hero_instance_data, change.change_hero_accessory_slot_data) else {
        return Err(anyhow::Error::from(GameError::InvalidValues).into());
    };
    let (hero, slot, changed) = state.store.wear_accessory(DEFAULT_ACCOUNT, who.hero_idx, *slot)?;
    let resp = ResponseHeroAccessoryChangeEquipData {
        result: ok_result(),
        result_hero_accessory_slot_change_data: Some(Box::new(HeroAccessorySlotChangeData {
            hero_instance_data: Some(Box::new(HeroInstanceData {
                hero_idx: hero.hero_idx,
                hero_table_id: hero.hero_table_id,
            })),
            change_hero_accessory_slot_data: Some(Box::new(slot)),
        })),
        result_hero_accessory_datas: list(changed),
        hero_accessory_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn active_weapon_skin_slot(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestActiveWeaponSkinSlot>,
) -> ApiResult {
    let mut changes = state.store.open_skin_slot(DEFAULT_ACCOUNT, req.hero_idx, req.item_idx)?;
    let resp = ResponseActiveWeaponSkinSlot {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_data: changes.items.pop().map(Box::new),
        hero_idx: req.hero_idx,
    };
    Ok(msgpack_response(&resp))
}

pub async fn raise_rarity(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestRaiseRarity>) -> ApiResult {
    let items: Vec<_> = req.consume_items.into_iter().flatten().flatten().map(|i| (i.item_idx, i.count)).collect();
    let (hero, changes) = state.store.raise_rarity(DEFAULT_ACCOUNT, req.hero_idx, &items)?;
    let resp = ResponseRaiseRarity {
        result: ok_result(),
        changed_hero_data: class_data(hero),
        changed_item_datas: list(changes.items),
    };
    Ok(msgpack_response(&resp))
}

pub async fn class_advancement(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestClassAdvancement>,
) -> ApiResult {
    let (hero, changes) = state.store.advance_class(DEFAULT_ACCOUNT, req.hero_idx, req.req_hero_class_int_id)?;
    let resp = ResponseClassAdvancement {
        result: ok_result(),
        changed_hero_data: class_data(hero),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_datas: list(changes.items),
    };
    Ok(msgpack_response(&resp))
}

pub async fn skill_level_up(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestSkillLevelUp>) -> ApiResult {
    let changes = state.store.level_up_skill(DEFAULT_ACCOUNT, req.hero_idx, req.skill_table_id, req.req_skill_lv)?;
    let resp = ResponseSkillLevelUp {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_datas: list(changes.items),
        skill_table_id: req.skill_table_id,
        req_skill_lv: req.req_skill_lv,
    };
    Ok(msgpack_response(&resp))
}

pub async fn transfer_hero_trait(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestTransferHeroTrait>,
) -> ApiResult {
    let source = req.source_hero_trait_data.map(|t| *t).unwrap_or_default();
    let place = req.target_hero_trait_data.as_ref().map_or(0, |t| t.pos_idx);
    let item_idx = req.consume_item_data.map_or(0, |c| c.item_idx);
    let (paid, stored) = state.store.move_trait(
        DEFAULT_ACCOUNT,
        (req.soruce_hero_idx, source.clone()),
        (req.target_hero_idx, place),
        item_idx,
    )?;
    let stored = stored.into_iter().map(|changed| TraitTransferChangedTraitInventoryData {
        changed_trait_inventory_data: Some(Box::new(changed)),
        trait_latest_update_time: now_ms(),
    });
    let resp = ResponseTransferHeroTrait {
        result: ok_result(),
        soruce_hero_idx: req.soruce_hero_idx,
        target_hero_idx: req.target_hero_idx,
        source_hero_trait_data: Some(Box::new(source)),
        target_hero_trait_data: req.target_hero_trait_data,
        changed_item_data: paid.map(Box::new),
        trait_transfer_changed_trait_inventory_data: list(stored.collect()),
    };
    Ok(msgpack_response(&resp))
}

pub async fn delete_hero_trait(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDeleteHeroTrait>,
) -> ApiResult {
    let gone = req.delete_hero_trait_data.unwrap_or_default();
    let item_idx = req.consume_item_data.map_or(0, |c| c.item_idx);
    let paid = state.store.delete_trait(DEFAULT_ACCOUNT, req.hero_idx, &gone, item_idx)?;
    let resp = ResponseDeleteHeroTrait {
        result: ok_result(),
        hero_idx: req.hero_idx,
        delete_hero_trait_data: Some(gone),
        changed_item_data: Some(Box::new(paid)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn change_demigod(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestChangeDemiGod>,
) -> ApiResult {
    let (paid, skill, level) =
        state.store.become_demigod(DEFAULT_ACCOUNT, req.hero_idx, req.demi_god_group_id, req.item_idx)?;
    let resp = ResponseChangeDemiGod {
        result: ok_result(),
        changed_item_data: Some(Box::new(paid)),
        hero_idx: req.hero_idx,
        demi_god_group_id: req.demi_god_group_id,
        random_demi_god_dominion_skill_id: skill,
        random_demi_god_dominion_skill_level: level,
    };
    Ok(msgpack_response(&resp))
}

pub async fn demigod_reset_skill(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDemiGodResetSkill>,
) -> ApiResult {
    let (paid, skill, level) = state.store.reroll_demigod(DEFAULT_ACCOUNT, req.hero_idx, req.item_idx)?;
    let resp = ResponseDemiGodResetSkill {
        result: ok_result(),
        changed_item_data: Some(Box::new(paid)),
        hero_idx: req.hero_idx,
        random_demi_god_dominion_skill_id: skill,
        random_demi_god_dominion_skill_level: level,
    };
    Ok(msgpack_response(&resp))
}

pub async fn demigod_select_skill(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestDemiGodSelectSkill>,
) -> ApiResult {
    let offer = (req.demi_god_dominion_skill_id, req.demi_god_dominion_skill_level);
    let (skill, level) = state.store.decide_demigod(DEFAULT_ACCOUNT, req.hero_idx, offer, req.is_change)?;
    let resp = ResponseDemiGodSelectSkill {
        result: ok_result(),
        hero_idx: req.hero_idx,
        demi_god_dominion_skill_id: skill,
        demi_god_dominion_skill_level: level,
    };
    Ok(msgpack_response(&resp))
}

pub async fn god_road_upgrade_level(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestGodRoadUpgradeLevel>,
) -> ApiResult {
    let paid = state.store.raise_god_road(DEFAULT_ACCOUNT, req.god_road_type, req.god_road_level, req.item_idx)?;
    let resp = ResponseGodRoadUpgradeLevel {
        result: ok_result(),
        changed_item_data: Some(Box::new(paid)),
        god_road_type: req.god_road_type,
        god_road_level: req.god_road_level,
    };
    Ok(msgpack_response(&resp))
}

pub async fn god_road_reset_level(State(state): State<SharedState>) -> ApiResult {
    let refund = state.store.reset_god_roads(DEFAULT_ACCOUNT)?;
    Ok(msgpack_response(&ResponseGodRoadResetLevel { result: ok_result(), changed_item_data: Some(Box::new(refund)) }))
}

pub async fn start_secret_room(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartHeroSecretRoom>,
) -> ApiResult {
    let opens = state.store.secret_rooms(DEFAULT_ACCOUNT, req.hero_idx)?;
    let resp = ResponseStartHeroSecretRoom { result: ok_result(), hero_secret_room_rank_opens: Some(opens.to_vec()) };
    Ok(msgpack_response(&resp))
}

pub async fn start_double_secret_room(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestStartHeroDoubleBodySecretRoom>,
) -> ApiResult {
    for hero in [&req.hero_data, &req.target_hero_data] {
        state.store.secret_rooms(DEFAULT_ACCOUNT, hero.as_ref().map_or(0, |h| h.hero_idx))?;
    }
    let resp = ResponseStartHeroDoubleBodySecretRoom {
        result: ok_result(),
        skin_table_id: req.skin_table_id,
        target_skin_table_id: req.target_skin_table_id,
    };
    Ok(msgpack_response(&resp))
}
