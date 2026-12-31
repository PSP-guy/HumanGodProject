//! Shop routes. The rules are in `hw_core::storage::shop_ops`; this file only speaks the protocol.

use axum::extract::State;

use hw_core::dto::{
    ChangedItemData, LimitedShopItemInfo, RequestBuyContentsTicket, RequestBuyDailySpawnShopItem,
    RequestBuyLimitedShopItem, RequestBuyNormalShopItem, RequestIAPCheckProduct, RequestIAPProcessPurchase,
    ResponseBuyContentsTicket, ResponseBuyDailySpawnShopItem, ResponseBuyLimitedShopItem, ResponseBuyNormalShopItem,
    ResponseGetDailySpawnShop, ResponseGetMonthlyPayReward, ResponseGetNormalShopList, ResponseIAPCheckProduct,
    ResponseIAPProcessPurchase, ResponseIAPPurchaseNotChecked, ResponseResetDailySpawnShop, ResultWealthData,
    ShopInAppPurchaseData,
};
use hw_core::game_error::GameError;
use hw_core::sanitizer::ok_result;
use hw_core::shop_tables::signed_count;
use hw_core::storage::now_ms;
use hw_core::storage::shop_ops::{Daily, Sale};

use crate::api::{ApiResult, Msgpack};
use crate::{msgpack_response, SharedState, DEFAULT_ACCOUNT};

pub(crate) type List<T> = Option<Vec<Option<Box<T>>>>;

pub(crate) fn list<T>(rows: Vec<T>) -> List<T> {
    Some(rows.into_iter().map(|row| Some(Box::new(row))).collect())
}

/// Time of the newest accessory change, only when there is one.
pub(super) fn accessory_time(changed: bool) -> Option<Vec<i64>> {
    Some(if changed { vec![now_ms()] } else { Vec::new() })
}

fn wealth_now(state: &SharedState) -> anyhow::Result<Option<Box<ResultWealthData>>> {
    Ok(Some(Box::new(state.store.current_wealth(DEFAULT_ACCOUNT)?)))
}

pub async fn buy_contents_ticket(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuyContentsTicket>,
) -> ApiResult {
    let (wealth, ticket, buy_count) = state.store.buy_ticket(DEFAULT_ACCOUNT, req.contents_ticket_type)?;
    let resp = ResponseBuyContentsTicket {
        result: ok_result(),
        result_wealth: Some(Box::new(wealth)),
        changed_contents_ticket_data: Some(Box::new(ticket)),
        buy_count,
    };
    Ok(msgpack_response(&resp))
}

pub async fn get_normal_shop_list(State(state): State<SharedState>) -> ApiResult {
    let resp = ResponseGetNormalShopList {
        result: ok_result(),
        shop_infos: list(state.store.load_shop_state(DEFAULT_ACCOUNT)?.normal),
        is_not_changed: false,
        shop_check_key: now_ms(),
    };
    Ok(msgpack_response(&resp))
}

pub async fn buy_normal_shop_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuyNormalShopItem>,
) -> ApiResult {
    let Sale { changes, bought } =
        state.store.buy_normal(DEFAULT_ACCOUNT, req.shop_table_id, req.slot_idx.into(), req.buy_cnt)?;
    let resp = ResponseBuyNormalShopItem {
        result: ok_result(),
        is_reset: false,
        result_wealth: Some(Box::new(changes.wealth)),
        update_item_datas: list(changes.items),
        update_inheritance_datas: list(changes.weapons),
        update_ticket_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: accessory_time(!changes.accessories.is_empty()),
        update_hero_accessory_datas: list(changes.accessories),
        add_lobby_table_id: changes.lobbies.first().copied().unwrap_or(0),
        update_buy_cnt: signed_count(bought),
    };
    Ok(msgpack_response(&resp))
}

pub async fn buy_limited_shop_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuyLimitedShopItem>,
) -> ApiResult {
    let id = req.shop_item_table_id;
    let Sale { changes, bought } = state.store.buy_limited(DEFAULT_ACCOUNT, id, req.buy_cnt.into())?;
    let resp = ResponseBuyLimitedShopItem {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        update_item_datas: list(changes.items),
        update_inheritance_datas: list(changes.weapons),
        update_ticket_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: accessory_time(!changes.accessories.is_empty()),
        update_hero_accessory_datas: list(changes.accessories),
        // Wearing accessories is not saved yet, so the client must not show it.
        hero_accessory_slot_change_data: Some(Vec::new()),
        add_lobby_table_id: changes.lobbies.first().copied().unwrap_or(0),
        update_limited_shop_item_info: Some(Box::new(LimitedShopItemInfo {
            shop_item_table_id: id,
            buy_cnt: bought.clamp(0, u8::MAX.into()) as u8,
        })),
    };
    Ok(msgpack_response(&resp))
}

pub async fn get_daily_spawn_shop(State(state): State<SharedState>) -> ApiResult {
    let shop = state.store.load_shop_state(DEFAULT_ACCOUNT)?.daily;
    Ok(msgpack_response(&ResponseGetDailySpawnShop { result: ok_result(), shop_info: Some(Box::new(shop)) }))
}

pub async fn buy_daily_spawn_shop_item(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestBuyDailySpawnShopItem>,
) -> ApiResult {
    let sold = state.store.buy_daily(DEFAULT_ACCOUNT, req.slot_idx.into(), req.buy_cnt)?;
    let empty = ResponseBuyDailySpawnShopItem {
        result: ok_result(),
        update_item_datas: Some(Vec::new()),
        update_inheritance_datas: Some(Vec::new()),
        update_ticket_datas: Some(Vec::new()),
        update_hero_accessory_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: Some(Vec::new()),
        ..Default::default()
    };
    let resp = match sold {
        Daily::Done(Sale { changes, bought }) => ResponseBuyDailySpawnShopItem {
            result_wealth: Some(Box::new(changes.wealth)),
            update_item_datas: list(changes.items),
            update_buy_cnt: signed_count(bought),
            ..empty
        },
        Daily::NewDay => ResponseBuyDailySpawnShopItem { is_reset: true, result_wealth: wealth_now(&state)?, ..empty },
    };
    Ok(msgpack_response(&resp))
}

pub async fn reset_daily_spawn_shop(State(state): State<SharedState>) -> ApiResult {
    let resp = match state.store.refresh_daily(DEFAULT_ACCOUNT)? {
        Daily::Done((changes, shop)) => ResponseResetDailySpawnShop {
            result: ok_result(),
            is_reset: false,
            result_wealth: Some(Box::new(changes.wealth)),
            update_item_datas: list::<ChangedItemData>(changes.items),
            shop_slot_table_ids: shop.slot_infos.map(|s| s.iter().flatten().map(|i| i.shop_slot_table_id).collect()),
            update_reset_cnt: shop.reset_cnt,
        },
        Daily::NewDay => ResponseResetDailySpawnShop {
            result: ok_result(),
            is_reset: true,
            result_wealth: wealth_now(&state)?,
            update_item_datas: Some(Vec::new()),
            shop_slot_table_ids: Some(Vec::new()),
            update_reset_cnt: 0,
        },
    };
    Ok(msgpack_response(&resp))
}

/// No fixed shop of the original tables has a refresh price.
pub async fn reset_normal_shop() -> ApiResult {
    Err(anyhow::Error::from(GameError::ShopCannotRefresh).into())
}

pub async fn iap_check_product(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestIAPCheckProduct>,
) -> ApiResult {
    let purchase_idx = state.store.open_pack_order(DEFAULT_ACCOUNT, req.in_app_pay_table_id)?;
    let resp = ResponseIAPCheckProduct {
        result: ok_result(),
        iap_error_code: 0,
        purchase_idx,
        yandex_payment_url: Some(String::new()),
    };
    Ok(msgpack_response(&resp))
}

pub async fn iap_process_purchase(
    State(state): State<SharedState>,
    Msgpack(req): Msgpack<RequestIAPProcessPurchase>,
) -> ApiResult {
    let purchase_idx = req.receipt.map_or(0, |r| r.purchase_idx);
    let done = state.store.finish_pack_order(DEFAULT_ACCOUNT, purchase_idx)?;
    let Sale { changes, bought } = done.sale;
    let resp = ResponseIAPProcessPurchase {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_datas: list(changes.items),
        changed_inheritance_datas: list(changes.weapons),
        changed_ticket_datas: Some(Vec::new()),
        changed_hero_datas: Some(Vec::new()),
        hero_accessory_latest_update_time: accessory_time(!changes.accessories.is_empty()),
        changed_hero_accessory_datas: list(changes.accessories),
        changed_purchase_data: Some(Box::new(ShopInAppPurchaseData { iap_table_id: done.pack_id, buy_cnt: bought })),
        changed_monthly_pay_data: done.membership.map(Box::new),
        changed_season_id: done.season_id,
        changed_live_event_id: 0,
        shop_limited_in_app_item_datas: Some(Vec::new()),
        paid_reroll_gacha_count: Some(Vec::new()),
        paid_weapon_reroll_gacha_count: Some(Vec::new()),
        product_id: Some(format!("local_iap_{}", done.pack_id)),
        shop_in_app_select_package_group_data: done.group.map(Box::new),
        add_lobby_table_ids: Some(changes.lobbies),
        free_tribute_boost_remain_count: 0,
    };
    Ok(msgpack_response(&resp))
}

/// Purchases are delivered at once, so none is ever left over for this route.
pub async fn iap_purchase_not_checked(State(state): State<SharedState>) -> ApiResult {
    let resp = ResponseIAPPurchaseNotChecked {
        result: ok_result(),
        result_wealth: wealth_now(&state)?,
        changed_item_datas: Some(Vec::new()),
        changed_inheritance_datas: Some(Vec::new()),
        changed_ticket_datas: Some(Vec::new()),
        changed_hero_datas: Some(Vec::new()),
        changed_hero_accessory_datas: Some(Vec::new()),
        shop_limited_in_app_item_datas: Some(Vec::new()),
        paid_reroll_gacha_count: Some(Vec::new()),
        paid_weapon_reroll_gacha_count: Some(Vec::new()),
        hero_accessory_latest_update_time: Some(Vec::new()),
        add_lobby_table_ids: Some(Vec::new()),
        ..Default::default()
    };
    Ok(msgpack_response(&resp))
}

pub async fn get_monthly_pay_reward(State(state): State<SharedState>) -> ApiResult {
    let (changes, tickets, memberships) = state.store.claim_memberships(DEFAULT_ACCOUNT)?;
    let next = |id| memberships.iter().find(|m| m.monthly_pay_id == id).map_or(0, |m| m.reward_time);
    let resp = ResponseGetMonthlyPayReward {
        result: ok_result(),
        result_wealth: Some(Box::new(changes.wealth)),
        changed_item_datas: list(changes.items),
        changed_contents_ticket_datas: list(tickets),
        ret_monthly_pay_reward_time1: next(1),
        ret_monthly_pay_reward_time2: next(2),
        ret_monthly_pay_reward_time3: next(3),
        ret_monthly_pay_reward_time4: next(4),
        ret_monthly_pay_reward_time5: next(5),
        ..Default::default()
    };
    Ok(msgpack_response(&resp))
}
