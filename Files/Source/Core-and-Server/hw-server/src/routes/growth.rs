//! Items that make heroes stronger, the trait store and the size of the bags.
//! The rules are in `hw_core::storage`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    ItemConsumeHeroData, ItemData, RequestExpandInven, RequestSetConfig, RequestTraitCreate, RequestTraitDisassemble,
    RequestUseHeroExpItem, RequestUseHeroSkillBookItem, RequestUseOilItem, RequestUseTraitPointItem,
    ResponseExpandInven, ResponseSetConfig, ResponseTraitAllInfos, ResponseTraitCreate, ResponseTraitDisassemble,
    ResponseUseHeroExpItem, ResponseUseHeroSkillBookItem, ResponseUseOilItem, ResponseUseTraitPointItem,
};
use hw_core::sanitizer::ok_result;
use hw_core::storage::now_ms;

use super::shop::list;
use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub async fn use_hero_exp_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUseHeroExpItem>,
) -> ApiResult {
    let items = req.consume_item_count_datas.into_iter().flatten().flatten();
    let items: Vec<_> = items.map(|i| (i.item_idx, i.count)).collect();
    let (hero, changes) = state.store.use_exp_items(DEFAULT_ACCOUNT, req.hero_idx, &items)?;
    let resp = ResponseUseHeroExpItem {
        result: ok_result(),
        item_consume_hero_data: Some(Box::new(ItemConsumeHeroData {
            hero_idx: hero.hero_idx,
            lv: hero.lv,
            exp: hero.exp,
            hero_capability_data: hero.hero_capability_data,
        })),
        update_item_datas: list(changes.items),
    };
    Ok(msgpack_response(&resp))
}

pub async fn use_skill_book(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUseHeroSkillBookItem>,
) -> ApiResult {
    let (paid, skill) = state.store.use_skill_book(DEFAULT_ACCOUNT, req.hero_idx, req.req_item_idx)?;
    let resp = ResponseUseHeroSkillBookItem {
        result: ok_result(),
        item_data: Some(Box::new(ItemData {
            item_idx: paid.item_idx,
            item_table_id: paid.item_table_id,
            count: paid.count,
        })),
        hero_skill_data: Some(Box::new(skill)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn use_oil_item(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestUseOilItem>) -> ApiResult {
    let (hero_table_id, since, paid) = state.store.use_oil(DEFAULT_ACCOUNT, req.hero_idx, req.use_item_idx)?;
    let resp = ResponseUseOilItem {
        result: ok_result(),
        hero_table_id,
        update_use_oil_time: since,
        update_item_data: Some(Box::new(paid)),
    };
    Ok(msgpack_response(&resp))
}

pub async fn use_trait_point_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestUseTraitPointItem>,
) -> ApiResult {
    let (item_idx, count) = req.consume_item_count_data.map_or((0, 0), |c| (c.item_idx, c.count));
    let (paid, ret_point) = state.store.use_trait_points(DEFAULT_ACCOUNT, item_idx, count)?;
    let resp = ResponseUseTraitPointItem { result: ok_result(), changed_item_data: Some(Box::new(paid)), ret_point };
    Ok(msgpack_response(&resp))
}

pub async fn trait_infos(State(state): State<SharedState>) -> ApiResult {
    Ok(msgpack_response(&ResponseTraitAllInfos {
        result: ok_result(),
        trait_latest_update_time: now_ms(),
        trait_inventory_datas: list(state.store.stored_traits(DEFAULT_ACCOUNT)?),
    }))
}

pub async fn trait_create(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestTraitCreate>) -> ApiResult {
    let (made, ret_point) = state.store.create_traits(DEFAULT_ACCOUNT, req.trait_rairity, req.count)?;
    let resp = ResponseTraitCreate {
        result: ok_result(),
        changed_trait_inventory_datas: list(made),
        ret_point,
        trait_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn trait_disassemble(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestTraitDisassemble>,
) -> ApiResult {
    let traits = req.disassemble_trait_datas.into_iter().flatten().flatten();
    let traits: Vec<_> = traits.map(|t| (t.trait_table_id, t.count)).collect();
    let (gone, ret_point) = state.store.disassemble_traits(DEFAULT_ACCOUNT, &traits)?;
    let resp = ResponseTraitDisassemble {
        result: ok_result(),
        changed_trait_inventory_datas: list(gone),
        ret_point,
        trait_latest_update_time: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn expand_inven(State(state): State<SharedState>, Msgpack(req): Msgpack<RequestExpandInven>) -> ApiResult {
    let (wealth, expand_count) = state.store.expand_bag(DEFAULT_ACCOUNT, req.inven_type, req.expand_count)?;
    let resp = ResponseExpandInven {
        result: ok_result(),
        result_wealth: Some(Box::new(wealth)),
        inven_type: req.inven_type,
        expand_count,
    };
    Ok(msgpack_response(&resp))
}

/// The client keeps this setting itself; the server has no alarms to send.
pub async fn set_config(Msgpack(req): Msgpack<RequestSetConfig>) -> ApiResult {
    Ok(msgpack_response(&ResponseSetConfig { result: ok_result(), push_alarm: req.push_alarm }))
}
