//! Shops: purchase limits, delivery, the daily shop, packs and memberships.
//! Real money packs are free. Everything else keeps its original price in gold, crystals or items.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::{
    ContentsTicketData, HeroAccessoryData, LimitedShopItemInfo, NormalShopInfo, ShopInAppPurchaseData,
    ShopInAppSelectPackageGroupData, ShopLimitedInAppItemData, ShopMonthlyPayData, SpawnShopInfo, SpawnShopSlot,
};
use crate::game_error::GameError;
use crate::mission_tables::mission_tables;
use crate::random;
use crate::reset_clock::{next_daily_reset_ms, Reset, DAY_MS};
use crate::shop_tables::{shop_tables, signed_count, Pack, PackEffect, Shop, ShopItem, Ware};
use crate::stage_tables::stage_tables;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::minigame_ops;
use crate::storage::pass_ops::is_bought;
use crate::storage::ticket_ops;
use crate::storage::{now_ms, NormalizedStore};

const MEMBERSHIP_MS: i64 = 30 * DAY_MS;

/// What the shop pages need at login.
#[derive(Debug, Clone, Default)]
pub struct ShopState {
    pub normal: Vec<NormalShopInfo>,
    pub daily: SpawnShopInfo,
    pub limited: Vec<LimitedShopItemInfo>,
    pub packs: Vec<ShopInAppPurchaseData>,
    pub groups: Vec<ShopInAppSelectPackageGroupData>,
    pub memberships: Vec<ShopMonthlyPayData>,
    pub lobbies: Vec<u16>,
}

/// A delivered purchase and how often it has been bought since the last reset.
#[derive(Debug)]
pub struct Sale {
    pub changes: Changes,
    pub bought: i32,
}

#[derive(Debug)]
pub struct PackSale {
    pub pack_id: i32,
    pub sale: Sale,
    pub membership: Option<ShopMonthlyPayData>,
    pub season_id: i32,
    pub group: Option<ShopInAppSelectPackageGroupData>,
}

/// The daily shop changes at the daily reset, so what the player saw may be gone.
#[derive(Debug)]
pub enum Daily<T> {
    Done(T),
    /// Nothing was sold; the client has to load the new offers.
    NewDay,
}

struct DailyShop {
    refresh_cnt: u8,
    reset_at_ms: i64,
    slots: Vec<u16>,
}

fn slot_key(shop: u16, slot: usize) -> i32 {
    i32::from(shop) * 100 + slot as i32
}

/// When purchases of these goods start over; 0 is never.
fn next_reset_ms(kind: &str, id: i32, now: i64) -> i64 {
    let shops = shop_tables();
    let reset = match kind {
        "normal" => u16::try_from(id / 100).ok().and_then(|shop| shops.normal_shop(shop)).map(|s| s.reset),
        "pack" => shops.pack(id).map(|p| p.reset),
        "daily" => Some(shops.daily_shop().reset),
        minigame_ops::SHOP => minigame_ops::reset_of(id),
        _ => None,
    };
    reset.unwrap_or(Reset::Never).next_ms(now)
}

/// Purchases of one kind that still count.
pub(super) fn counts(conn: &Connection, uid: i64, kind: &str, now: i64) -> Result<BTreeMap<i32, i32>> {
    let mut stmt =
        conn.prepare("SELECT goods_id, count, reset_at_ms FROM shop_purchases WHERE uid = ?1 AND kind = ?2")?;
    let rows = stmt.query_map(params![uid, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?)))?;
    let rows: Vec<(i32, i32, i64)> = rows.collect::<rusqlite::Result<_>>()?;
    // A reset later than the next one means the clock was set back; it must not lock the goods until then.
    let current = |id, reset_at: i64| reset_at == 0 || (now < reset_at && reset_at <= next_reset_ms(kind, id, now));
    Ok(rows.into_iter().filter(|&(id, _, reset_at)| current(id, reset_at)).map(|(id, n, _)| (id, n)).collect())
}

/// Counts `times` more purchases, or refuses with `full` above the limit. Returns the new count.
pub(super) struct Counter<'a> {
    pub kind: &'a str,
    pub id: i32,
    /// 0 is unlimited.
    pub limit: i32,
    pub full: GameError,
}

impl Counter<'_> {
    pub fn add(&self, tx: &Transaction, uid: i64, times: i32, now: i64) -> Result<i32> {
        if times < 1 {
            return Err(GameError::InvalidBuyCount.into());
        }
        let before = counts(tx, uid, self.kind, now)?.get(&self.id).copied().unwrap_or(0);
        let after = before.checked_add(times).ok_or(GameError::InvalidBuyCount)?;
        if self.limit > 0 && after > self.limit {
            return Err(self.full.into());
        }
        super::write_one(
            tx,
            "INSERT INTO shop_purchases (uid, kind, goods_id, count, reset_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(uid, kind, goods_id) DO UPDATE SET count = excluded.count, reset_at_ms = excluded.reset_at_ms",
            params![uid, self.kind, self.id, after, next_reset_ms(self.kind, self.id, now)],
        )?;
        Ok(after)
    }
}

fn wares(lines: &[Ware], times: i32) -> Result<Vec<Good>, GameError> {
    lines.iter().map(|w| w.times(times).ok_or(GameError::InvalidBuyCount)).collect()
}

/// Takes every price and hands over the goods.
pub(super) fn deliver(tx: &Transaction, uid: i64, good: Ware, prices: &[Ware], times: i32) -> Result<Changes> {
    let goods = wares(&[good], times)?;
    let paid = match wares(prices, times)?[..] {
        [] => Changes::default(),
        [Good::Cash(crystals)] => ledger::consume_crystals(tx, uid, crystals)?,
        ref others => ledger::consume(tx, uid, others)?,
    };
    Ok(ledger::grant(tx, uid, &goods)?.after_paying(paid))
}

/// One offer per slot. An offer appears twice only if its slot has nothing else.
fn draw(shop: &Shop) -> Vec<u16> {
    let mut drawn = Vec::new();
    for options in &shop.slots {
        let fresh: Vec<u16> = options.iter().copied().filter(|id| !drawn.contains(id)).collect();
        let options = if fresh.is_empty() { options } else { &fresh };
        drawn.push(options[random::below(options.len() as u64) as usize]);
    }
    drawn
}

fn save_daily(tx: &Transaction, uid: i64, shop: &DailyShop) -> Result<()> {
    super::write_one(
        tx,
        "INSERT INTO daily_shops (uid, refresh_cnt, reset_at_ms, slots_json) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(uid) DO UPDATE SET refresh_cnt = excluded.refresh_cnt, reset_at_ms = excluded.reset_at_ms,
             slots_json = excluded.slots_json",
        params![uid, shop.refresh_cnt, shop.reset_at_ms, serde_json::to_string(&shop.slots)?],
    )?;
    tx.execute("DELETE FROM shop_purchases WHERE uid = ?1 AND kind = 'daily'", params![uid])?;
    Ok(())
}

/// Today's offers and whether they were drawn just now. Unreadable offers are drawn again.
fn daily_shop(tx: &Transaction, uid: i64, now: i64) -> Result<(DailyShop, bool)> {
    let table = shop_tables().daily_shop();
    let saved: Option<(u8, i64, String)> = tx
        .query_row("SELECT refresh_cnt, reset_at_ms, slots_json FROM daily_shops WHERE uid = ?1", params![uid], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    if let Some((refresh_cnt, reset_at_ms, json)) = saved {
        let slots: Vec<u16> = serde_json::from_str(&json).unwrap_or_default();
        let readable =
            slots.len() == table.slots.len() && slots.iter().all(|id| shop_tables().shop_item(*id).is_some());
        // A reset more than a day away means the clock was set back.
        if readable && now < reset_at_ms && reset_at_ms <= next_daily_reset_ms(now) {
            return Ok((DailyShop { refresh_cnt, reset_at_ms, slots }, false));
        }
    }
    let shop = DailyShop { refresh_cnt: 0, reset_at_ms: next_daily_reset_ms(now), slots: draw(table) };
    save_daily(tx, uid, &shop)?;
    Ok((shop, true))
}

fn daily_info(tx: &Transaction, uid: i64, shop: &DailyShop, now: i64) -> Result<SpawnShopInfo> {
    let bought = counts(tx, uid, "daily", now)?;
    let slots = shop.slots.iter().enumerate().map(|(slot, id)| {
        let buy_cnt = signed_count(bought.get(&(slot as i32)).copied().unwrap_or(0));
        Some(Box::new(SpawnShopSlot { shop_slot_table_id: *id, buy_cnt }))
    });
    Ok(SpawnShopInfo {
        reset_cnt: shop.refresh_cnt,
        daily_reset_time: shop.reset_at_ms,
        slot_infos: Some(slots.collect()),
    })
}

fn group_count(group_id: i32, bought: &BTreeMap<i32, i32>) -> i32 {
    let in_group = |id: &i32| shop_tables().pack(*id).is_some_and(|p| p.group.0 == group_id);
    bought.iter().filter(|(id, _)| in_group(id)).map(|(_, n)| n).sum()
}

fn memberships(conn: &Connection, uid: i64) -> Result<Vec<ShopMonthlyPayData>> {
    let mut stmt = conn
        .prepare("SELECT pay_id, expire_at_ms, next_reward_at_ms FROM monthly_pays WHERE uid = ?1 ORDER BY pay_id")?;
    let rows = stmt.query_map(params![uid], |r| {
        Ok(ShopMonthlyPayData { monthly_pay_id: r.get(0)?, expire_time: r.get(1)?, reward_time: r.get(2)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Adds 30 days. Buying again early keeps the days that are left.
fn extend_membership(tx: &Transaction, uid: i64, pay_id: u8, now: i64) -> Result<ShopMonthlyPayData> {
    let old = memberships(tx, uid)?.into_iter().find(|m| m.monthly_pay_id == pay_id);
    let (expire, reward_time) = old.map_or((0, 0), |m| (m.expire_time, m.reward_time));
    let expire_time = expire.max(now) + MEMBERSHIP_MS;
    super::write_one(
        tx,
        "INSERT INTO monthly_pays (uid, pay_id, expire_at_ms, next_reward_at_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(uid, pay_id) DO UPDATE SET expire_at_ms = excluded.expire_at_ms",
        params![uid, pay_id, expire_time, reward_time],
    )?;
    Ok(ShopMonthlyPayData { monthly_pay_id: pay_id, expire_time, reward_time })
}

/// Refuses a pack that cannot be delivered or is sold out. Used before and at the delivery.
fn check_pack(conn: &Connection, uid: i64, pack: &Pack, now: i64) -> Result<()> {
    match pack.effect() {
        PackEffect::Unsupported => return Err(GameError::ShopNotActive.into()),
        PackEffect::SeasonPass(id) if !mission_tables().season(id).is_some_and(|s| s.is_open(now)) => {
            return Err(GameError::PassSaleOver.into())
        }
        PackEffect::SeasonPass(id) if is_bought(conn, uid, id)? => return Err(GameError::SeasonPassOwned.into()),
        _ => {}
    }
    if pack.offer.is_some() && !open_offers(conn, uid, now)?.iter().any(|o| o.iap_table_id == pack.id) {
        return Err(GameError::ShopNotActive.into());
    }
    let bought = counts(conn, uid, "pack", now)?;
    let (group, group_limit) = pack.group;
    let pack_full = pack.limit > 0 && bought.get(&pack.id).is_some_and(|n| *n >= pack.limit);
    if pack_full || (group_limit > 0 && group_count(group, &bought) >= group_limit) {
        return Err(GameError::PackLimitReached.into());
    }
    Ok(())
}

/// The packs a contract opened. The client reads the end as a time in seconds.
pub(super) fn open_offers(conn: &Connection, uid: i64, now: i64) -> Result<Vec<ShopLimitedInAppItemData>> {
    let mut stmt =
        conn.prepare("SELECT pack_id, expire_at_ms FROM pack_offers WHERE uid = ?1 AND expire_at_ms > ?2 ORDER BY 2")?;
    let rows = stmt.query_map([uid, now], |r| {
        let expires: i64 = r.get(1)?;
        Ok(ShopLimitedInAppItemData { iap_table_id: r.get(0)?, expired_time: (expires / 1000) as i32 })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Opens the pack of a hero or weapon that was just contracted, unless it is open or sold out.
pub(super) fn offer_pack(
    tx: &Transaction,
    uid: i64,
    weapon: bool,
    id: i32,
    now: i64,
) -> Result<Option<ShopLimitedInAppItemData>> {
    let Some((pack, offer)) = shop_tables().offered_pack(weapon, id) else { return Ok(None) };
    let is_new = || Ok::<_, anyhow::Error>(!open_offers(tx, uid, now)?.iter().any(|o| o.iap_table_id == pack.id));
    let sold = counts(tx, uid, "pack", now)?.get(&pack.id).is_some_and(|n| *n >= pack.limit);
    if sold || !is_new()? {
        return Ok(None);
    }
    super::write_one(
        tx,
        "INSERT OR REPLACE INTO pack_offers (uid, pack_id, expire_at_ms) VALUES (?1, ?2, ?3)",
        params![uid, pack.id, now + offer.duration_ms()],
    )?;
    Ok(open_offers(tx, uid, now)?.into_iter().find(|o| o.iap_table_id == pack.id))
}

impl NormalizedStore {
    fn shop_uid(&self, account_id: &str) -> Result<i64> {
        Ok(self.get_or_create_account(account_id, "Commander")?.uid)
    }

    pub fn load_shop_state(&self, account_id: &str) -> Result<ShopState> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let normal = counts(&tx, uid, "normal", now)?;
        let packs = counts(&tx, uid, "pack", now)?;
        let mut groups: Vec<i32> =
            packs.keys().filter_map(|id| shop_tables().pack(*id)).map(|p| p.group.0).filter(|g| *g > 0).collect();
        groups.sort();
        groups.dedup();
        let (shop, _) = daily_shop(&tx, uid, now)?;
        let limited = counts(&tx, uid, "limited", now)?.into_iter();
        let state = ShopState {
            normal: shop_tables()
                .normal_shops(|shop, slot| normal.get(&slot_key(shop, slot)).copied().unwrap_or(0), now),
            daily: daily_info(&tx, uid, &shop, now)?,
            limited: limited
                .map(|(id, n)| LimitedShopItemInfo { shop_item_table_id: id as u16, buy_cnt: n.min(255) as u8 })
                .collect(),
            groups: groups
                .into_iter()
                .map(|g| ShopInAppSelectPackageGroupData {
                    select_package_group_id: g,
                    buy_cnt: group_count(g, &packs),
                })
                .collect(),
            packs: packs
                .into_iter()
                .map(|(iap_table_id, buy_cnt)| ShopInAppPurchaseData { iap_table_id, buy_cnt })
                .collect(),
            memberships: memberships(&tx, uid)?,
            lobbies: tx
                .prepare("SELECT lobby_id FROM lobbies WHERE uid = ?1 ORDER BY lobby_id")?
                .query_map(params![uid], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        tx.commit()?;
        Ok(state)
    }

    pub fn accessories(&self, account_id: &str) -> Result<Vec<HeroAccessoryData>> {
        let uid = self.shop_uid(account_id)?;
        let conn = self.connect()?;
        let mut stmt = conn.prepare("SELECT table_id, count FROM accessories WHERE uid = ?1 ORDER BY table_id")?;
        let rows = stmt
            .query_map(params![uid], |r| Ok(HeroAccessoryData { accessory_table_id: r.get(0)?, count: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn buy_normal(&self, account_id: &str, shop_id: u16, slot: usize, times: i32) -> Result<Sale> {
        let shop = shop_tables().normal_shop(shop_id).ok_or(GameError::UnknownShop)?;
        let offer = *shop.slots.get(slot).and_then(|s| s.first()).ok_or(GameError::UnknownShopSlot)?;
        let item = shop_tables().shop_item(offer).ok_or(GameError::UnknownShopItem)?;
        let now = now_ms();
        let counter = Counter {
            kind: "normal",
            id: slot_key(shop_id, slot),
            limit: item.limit,
            full: GameError::ShopLimitReached,
        };
        self.sell(account_id, item, &counter, times, now)
    }

    pub fn buy_limited(&self, account_id: &str, id: u16, times: i32) -> Result<Sale> {
        let item = shop_tables().limited_item(id).ok_or(GameError::UnknownLimitedShopItem)?;
        let counter = Counter { kind: "limited", id: id.into(), limit: item.limit, full: GameError::ShopLimitReached };
        self.sell(account_id, item, &counter, times, now_ms())
    }

    fn sell(&self, account_id: &str, item: &ShopItem, counter: &Counter, times: i32, now: i64) -> Result<Sale> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let bought = counter.add(&tx, uid, times, now)?;
        let changes = deliver(&tx, uid, item.good, item.price.as_slice(), times)?;
        tx.commit()?;
        Ok(Sale { changes, bought })
    }

    pub fn buy_daily(&self, account_id: &str, slot: usize, times: i32) -> Result<Daily<Sale>> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let (shop, new) = daily_shop(&tx, uid, now)?;
        if new {
            tx.commit()?;
            return Ok(Daily::NewDay);
        }
        let offer = *shop.slots.get(slot).ok_or(GameError::UnknownShopSlot)?;
        let item = shop_tables().shop_item(offer).ok_or(GameError::UnknownShopItem)?;
        let counter = Counter { kind: "daily", id: slot as i32, limit: item.limit, full: GameError::ShopLimitReached };
        let bought = counter.add(&tx, uid, times, now)?;
        let changes = deliver(&tx, uid, item.good, item.price.as_slice(), times)?;
        tx.commit()?;
        Ok(Daily::Done(Sale { changes, bought }))
    }

    /// Draws new offers for crystals; each refresh of a day costs more.
    pub fn refresh_daily(&self, account_id: &str) -> Result<Daily<(Changes, SpawnShopInfo)>> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let (mut shop, new) = daily_shop(&tx, uid, now)?;
        if new {
            tx.commit()?;
            return Ok(Daily::NewDay);
        }
        let table = shop_tables().daily_shop();
        let cost = *table.refresh_cash.get(usize::from(shop.refresh_cnt)).ok_or(GameError::ShopRefreshLimitReached)?;
        let changes = ledger::consume_crystals(&tx, uid, cost)?;
        shop.refresh_cnt += 1;
        shop.slots = draw(table);
        save_daily(&tx, uid, &shop)?;
        let info = daily_info(&tx, uid, &shop, now)?;
        tx.commit()?;
        Ok(Daily::Done((changes, info)))
    }

    /// Reserves a purchase number. Only the newest order of an account stays open.
    pub fn open_pack_order(&self, account_id: &str, pack_id: i32) -> Result<i64> {
        let pack = shop_tables().pack(pack_id).ok_or(GameError::ShopNotActive)?;
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        check_pack(&tx, uid, pack, now_ms())?;
        tx.execute("DELETE FROM pack_orders WHERE uid = ?1", params![uid])?;
        let stale = tx.prepare("SELECT 1 FROM pack_orders WHERE uid = ?1")?.exists([uid])?;
        anyhow::ensure!(!stale, "previous pack order still open");
        super::write_one(&tx, "INSERT INTO pack_orders (uid, pack_id) VALUES (?1, ?2)", params![uid, pack_id])?;
        let purchase_idx = tx.last_insert_rowid();
        tx.commit()?;
        Ok(purchase_idx)
    }

    /// Delivers an open order once. A receipt without a number stands for the open order.
    pub fn finish_pack_order(&self, account_id: &str, purchase_idx: i64) -> Result<PackSale> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        // Never consume multiple orders for a receipt without a purchase number.
        let pack_id: i32 = tx
            .query_one(
                "DELETE FROM pack_orders WHERE uid = ?1 AND (?2 = 0 OR purchase_idx = ?2) RETURNING pack_id",
                params![uid, purchase_idx],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(GameError::UnknownPurchase)?;
        let pack = shop_tables().pack(pack_id).ok_or(GameError::ShopNotActive)?;
        check_pack(&tx, uid, pack, now)?;
        let counter = Counter { kind: "pack", id: pack_id, limit: pack.limit, full: GameError::PackLimitReached };
        let bought = counter.add(&tx, uid, 1, now)?;

        let mut goods = wares(&pack.goods, 1)?;
        if bought == 1 {
            goods.extend(wares(&pack.first, 1)?);
        }
        let (mut membership, mut season_id) = (None, 0);
        match pack.effect() {
            PackEffect::MonthlyPay(id) => {
                membership = Some(extend_membership(&tx, uid, id, now)?);
                for pay in shop_tables().monthly_pays.iter().filter(|m| m.id == id) {
                    goods.extend(wares(&pay.now, 1)?);
                }
            }
            PackEffect::SeasonPass(id) => {
                super::write_one(&tx, "INSERT INTO season_passes (uid, season_id) VALUES (?1, ?2)", params![uid, id])?;
                season_id = id;
            }
            PackEffect::None | PackEffect::Unsupported => {}
        }
        let changes = ledger::grant(&tx, uid, &goods)?;
        let group = match pack.group {
            (0, _) => None,
            (id, _) => Some(ShopInAppSelectPackageGroupData {
                select_package_group_id: id,
                buy_cnt: group_count(id, &counts(&tx, uid, "pack", now)?),
            }),
        };
        tx.commit()?;
        Ok(PackSale { pack_id, sale: Sale { changes, bought }, membership, season_id, group })
    }

    /// Today's crystals, items and stage tickets of every active membership, once a day.
    pub fn claim_memberships(
        &self,
        account_id: &str,
    ) -> Result<(Changes, Vec<ContentsTicketData>, Vec<ShopMonthlyPayData>)> {
        let uid = self.shop_uid(account_id)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let next = next_daily_reset_ms(now);
        let mut goods = Vec::new();
        let mut ticket_grants: BTreeMap<u8, u8> = BTreeMap::new();
        for m in memberships(&tx, uid)? {
            // A claim time more than a day away means the clock was set back.
            let waiting = now < m.reward_time && m.reward_time <= next;
            let row = shop_tables().monthly_pays.iter().find(|p| p.id == m.monthly_pay_id);
            if let (true, false, Some(row)) = (m.expire_time > now, waiting, row) {
                for &ware in &row.daily {
                    if let Some((kind, add)) = ware.ticket() {
                        if !stage_tables().tickets.contains_key(&kind) {
                            return Err(GameError::InvalidBuyCount.into());
                        }
                        let entry = ticket_grants.entry(kind).or_insert(0);
                        *entry = entry.saturating_add(add);
                    } else {
                        goods.push(ware.times(1).ok_or(GameError::InvalidBuyCount)?);
                    }
                }
                super::write_one(
                    &tx,
                    "UPDATE monthly_pays SET next_reward_at_ms = ?1 WHERE uid = ?2 AND pay_id = ?3",
                    params![next, uid, m.monthly_pay_id],
                )?;
            }
        }
        if goods.is_empty() && ticket_grants.is_empty() {
            return Err(GameError::NoMembershipReward.into());
        }
        let changes = ledger::grant(&tx, uid, &goods)?;
        let mut tickets = Vec::with_capacity(ticket_grants.len());
        for (kind, add) in ticket_grants {
            tickets.push(ticket_ops::grant_ticket(&tx, uid, kind, add, now)?);
        }
        let after = memberships(&tx, uid)?;
        tx.commit()?;
        Ok((changes, tickets, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::SeasonPassData;
    use crate::storage::test_support::CLOCK;

    const ACC: &str = "shopper";

    struct Fixture(std::path::PathBuf, NormalizedStore);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(name: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("hw_shop_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = NormalizedStore::open(dir.join("t.db")).unwrap();
        Fixture(dir, store)
    }

    fn code<T: std::fmt::Debug>(r: Result<T>) -> GameError {
        *r.unwrap_err().downcast_ref::<GameError>().unwrap()
    }

    fn sql(s: &NormalizedStore, text: &str) {
        s.connect().unwrap().execute_batch(text).unwrap();
    }

    fn give(s: &NormalizedStore, id: i32, count: i32) {
        let mail = s.send_mail(ACC, "t", "", &[Good::Item { id, count }], 1).unwrap();
        s.claim_mails(ACC, &[mail]).unwrap();
    }

    #[test]
    fn settlement_rejects_an_unrepresentable_purchase_count() {
        let f = fixture("overflow");
        let s = &f.1;
        let uid = s.get_or_create_account(ACC, "Commander").unwrap().uid;
        let mut conn = s.connect().unwrap();
        let tx = conn.transaction().unwrap();
        let counter = Counter { kind: "normal", id: 500, limit: 0, full: GameError::ShopLimitReached };
        let now = now_ms();
        counter.add(&tx, uid, i32::MAX, now).unwrap();
        assert_eq!(code(counter.add(&tx, uid, 1, now)), GameError::InvalidBuyCount);
    }

    #[test]
    fn a_purchase_is_paid_delivered_and_limited_until_the_reset() {
        let f = fixture("normal");
        let s = &f.1;
        let sale = s.buy_normal(ACC, 5, 0, 2).unwrap(); // 100,000 gold for 100 crystals, three a day
        let wealth = &sale.changes.wealth;
        assert_eq!((sale.bought, wealth.changed_gold, wealth.changed_cash_free), (2, 200_000, -200));
        assert_eq!(code(s.buy_normal(ACC, 5, 0, 2)), GameError::ShopLimitReached);
        assert_eq!(s.buy_normal(ACC, 5, 0, 1).unwrap().bought, 3);
        sql(s, "UPDATE shop_purchases SET reset_at_ms = 1");
        assert_eq!(s.load_shop_state(ACC).unwrap().normal[3].buy_cnts, Some(vec![0]));
        assert_eq!(s.buy_normal(ACC, 5, 0, 1).unwrap().bought, 1);
        assert_eq!(code(s.buy_normal(ACC, 5, 0, 0)), GameError::InvalidBuyCount);
        assert_eq!(code(s.buy_normal(ACC, 5, 0, i32::MIN)), GameError::InvalidBuyCount);
        assert_eq!(code(s.buy_normal(ACC, 5, 1, 1)), GameError::UnknownShopSlot);
        assert_eq!(code(s.buy_normal(ACC, 1, 0, 1)), GameError::UnknownShop, "the daily shop has its own route");
    }

    #[test]
    fn who_cannot_pay_gets_nothing() {
        let f = fixture("poor");
        let s = &f.1;
        s.load_shop_state(ACC).unwrap();
        sql(s, "UPDATE accounts SET gold = 299, cash = 60, cash_free = 39");
        assert_eq!(code(s.buy_normal(ACC, 5, 0, 1)), GameError::NotEnoughCash);
        let slot = shop_tables().daily_shop().slots.iter().position(|ids| ids == &[10]).unwrap();
        assert_eq!(code(s.buy_daily(ACC, slot, 1)), GameError::NotEnoughGold);
        let state = s.load_shop_state(ACC).unwrap();
        assert_eq!(state.normal[3].buy_cnts, Some(vec![0]), "a refusal is not counted");
        sql(s, "UPDATE accounts SET cash_free = 40");
        let wealth = s.buy_normal(ACC, 5, 0, 1).unwrap().changes.wealth;
        assert_eq!((wealth.cash, wealth.cash_free, wealth.gold), (0, 0, 100_299));
    }

    #[test]
    fn an_exchange_takes_the_shards_or_nothing() {
        let f = fixture("exchange");
        let s = &f.1;
        give(s, 303, 12);
        let sale = s.buy_normal(ACC, 4, 0, 2).unwrap();
        let moved: Vec<_> = sale.changes.items.iter().map(|i| (i.item_table_id, i.count, i.changed_count)).collect();
        assert_eq!(moved, [(303, 2, -10), (301, 2, 2)]);
        assert_eq!(code(s.buy_normal(ACC, 4, 0, 1)), GameError::NotEnoughItems);
        assert_eq!(s.load_shop_state(ACC).unwrap().normal[2].buy_cnts, Some(vec![2, 0]), "the refusal is not counted");
        assert_eq!(code(s.buy_normal(ACC, 4, 0, i32::MAX)), GameError::InvalidBuyCount);
    }

    #[test]
    fn limited_goods_reach_their_own_inventories() {
        let f = fixture("limited");
        let s = &f.1;
        let lobby = s.buy_limited(ACC, 170, 1).unwrap();
        assert_eq!(lobby.changes.lobbies, [14]);
        assert_eq!(code(s.buy_limited(ACC, 170, 1)), GameError::LobbyOwned);
        assert_eq!(code(s.buy_limited(ACC, 59, 1)), GameError::InvalidBuyCount, "expired stage tickets");
        assert_eq!(code(s.buy_limited(ACC, u16::MAX, 1)), GameError::UnknownLimitedShopItem);
        let state = s.load_shop_state(ACC).unwrap();
        assert_eq!((state.lobbies, state.limited.len()), (vec![14], 1));
        let accessory = (1..=u16::MAX)
            .find(|id| {
                shop_tables().limited_item(*id).is_some_and(|i| matches!(i.good.times(1), Some(Good::Accessory { .. })))
            })
            .unwrap();
        assert_eq!(s.buy_limited(ACC, accessory, 2).unwrap().changes.accessories[0].count, 2);
        assert_eq!(s.buy_limited(ACC, accessory, 1).unwrap().changes.accessories[0].count, 3);
        assert_eq!(s.accessories(ACC).unwrap()[0].count, 3);
    }

    #[test]
    fn the_daily_shop_stays_the_same_until_it_is_refreshed_or_a_day_passes() {
        let f = fixture("daily");
        let s = &f.1;
        let offers = |s: &NormalizedStore| s.load_shop_state(ACC).unwrap().daily;
        let first = offers(s);
        assert_eq!(first, offers(s));
        let ids: Vec<_> = first.slot_infos.iter().flatten().flatten().map(|i| i.shop_slot_table_id).collect();
        for (id, options) in ids.iter().zip(&shop_tables().daily_shop().slots) {
            assert!(options.contains(id));
            assert_eq!(ids.iter().filter(|other| *other == id).count(), 1, "{ids:?}");
        }
        assert!(matches!(s.buy_daily(ACC, 4, 1).unwrap(), Daily::Done(Sale { bought: 1, .. })));
        assert_eq!(code(s.buy_daily(ACC, 4, 1)), GameError::ShopLimitReached);
        assert_eq!(code(s.buy_daily(ACC, 10, 1)), GameError::UnknownShopSlot);

        for cost in [5, 15, 40, 100, 200] {
            let Daily::Done((changes, info)) = s.refresh_daily(ACC).unwrap() else { panic!("no new day") };
            assert_eq!(changes.wealth.changed_cash_free, -cost);
            assert!(info.slot_infos.unwrap().iter().flatten().all(|i| i.buy_cnt == 0));
        }
        assert_eq!(code(s.refresh_daily(ACC)), GameError::ShopRefreshLimitReached);

        sql(s, "UPDATE daily_shops SET reset_at_ms = 1");
        assert!(matches!(s.buy_daily(ACC, 0, 1).unwrap(), Daily::NewDay), "yesterday's offer is not sold");
        assert_eq!(offers(s).reset_cnt, 0);
        sql(s, "UPDATE daily_shops SET slots_json = 'broken'");
        assert_eq!(offers(s).slot_infos.unwrap().len(), 10);
    }

    #[test]
    fn crystals_are_taken_from_the_free_ones_first() {
        let f = fixture("crystals");
        let s = &f.1;
        s.load_shop_state(ACC).unwrap();
        sql(s, "UPDATE accounts SET cash_free = 2, cash = 3");
        let Daily::Done((changes, _)) = s.refresh_daily(ACC).unwrap() else { panic!("no new day") };
        assert_eq!((changes.wealth.cash_free, changes.wealth.cash), (0, 0));
        assert_eq!(code(s.refresh_daily(ACC)), GameError::NotEnoughCash);
    }

    #[test]
    fn a_pack_is_delivered_exactly_once() {
        let f = fixture("pack");
        let s = &f.1;
        let order = s.open_pack_order(ACC, 10).unwrap(); // 33 crystals and 33 more the first time
        let sale = s.finish_pack_order(ACC, order).unwrap();
        let wealth = &sale.sale.changes.wealth;
        assert_eq!((sale.pack_id, wealth.changed_cash, wealth.changed_cash_free), (10, 33, 33));
        assert_eq!(code(s.finish_pack_order(ACC, order)), GameError::UnknownPurchase);
        assert_eq!(code(s.finish_pack_order(ACC, 0)), GameError::UnknownPurchase);
        assert_eq!(code(s.open_pack_order(ACC, 10)), GameError::PackLimitReached);
        let abandoned = s.open_pack_order(ACC, 4).unwrap();
        s.open_pack_order(ACC, 5).unwrap();
        assert_eq!(code(s.finish_pack_order(ACC, abandoned)), GameError::UnknownPurchase);
        assert_eq!(s.finish_pack_order(ACC, 0).unwrap().pack_id, 5);
        assert_eq!(code(s.open_pack_order(ACC, 16)), GameError::ShopNotActive);
        assert_eq!(code(s.open_pack_order(ACC, -1)), GameError::ShopNotActive);
    }

    #[test]
    fn one_choice_uses_up_the_whole_group() {
        let f = fixture("group");
        let s = &f.1;
        let order = s.open_pack_order(ACC, 3001).unwrap();
        let group = s.finish_pack_order(ACC, order).unwrap().group.unwrap();
        assert_eq!((group.select_package_group_id, group.buy_cnt), (1, 1));
        assert_eq!(code(s.open_pack_order(ACC, 3002)), GameError::PackLimitReached);
        assert_eq!(s.load_shop_state(ACC).unwrap().groups, [group]);
    }

    #[test]
    fn memberships_add_up_and_pay_once_a_day() {
        let f = fixture("monthly");
        let s = &f.1;
        assert_eq!(code(s.claim_memberships(ACC)), GameError::NoMembershipReward);
        let buy = |id| {
            let order = s.open_pack_order(ACC, id).unwrap();
            s.finish_pack_order(ACC, order).unwrap()
        };
        let first = buy(2);
        assert_eq!(first.sale.changes.wealth.changed_cash, 300);
        let (changes, tickets, _) = s.claim_memberships(ACC).unwrap();
        assert_eq!(changes.wealth.changed_cash_free, 50);
        assert_eq!(
            tickets.iter().map(|t| (t.contents_ticket_type, t.count)).collect::<Vec<_>>(),
            vec![(1, 4), (2, 4)]
        );
        assert_eq!(code(s.claim_memberships(ACC)), GameError::NoMembershipReward);
        let again = buy(2).membership.unwrap();
        assert_eq!(again.expire_time, first.membership.unwrap().expire_time + MEMBERSHIP_MS);
        assert_eq!(code(s.claim_memberships(ACC)), GameError::NoMembershipReward, "buying again is not a second day");
        let third = buy(302);
        assert_eq!(third.sale.changes.wealth.changed_cash, 300);
        let (changes3, tickets3, _) = s.claim_memberships(ACC).unwrap();
        assert_eq!((changes3.wealth.changed_gold, changes3.wealth.changed_cash_free), (30_000, 50));
        assert_eq!(changes3.items.iter().map(|i| (i.item_table_id, i.changed_count)).collect::<Vec<_>>(), vec![(501, 1)]);
        assert_eq!(
            tickets3.iter().map(|t| (t.contents_ticket_type, t.count)).collect::<Vec<_>>(),
            vec![(1, 5), (2, 5)]
        );
        sql(s, "UPDATE monthly_pays SET next_reward_at_ms = 1");
        assert!(s.claim_memberships(ACC).is_ok());
        sql(s, "UPDATE monthly_pays SET next_reward_at_ms = 1, expire_at_ms = 1");
        assert_eq!(code(s.claim_memberships(ACC)), GameError::NoMembershipReward);
    }

    #[test]
    fn e19_a_clock_set_back_locks_nothing_and_pays_nothing_twice() {
        let f = fixture("clock");
        let s = &f.1;
        let weekly = (1..2000)
            .find(|id| {
                let pack = shop_tables().pack(*id);
                pack.is_some_and(|p| p.reset == Reset::Weekly && p.limit == 1 && p.effect() == PackEffect::None)
            })
            .unwrap();
        for id in [weekly, 2] {
            let order = s.open_pack_order(ACC, id).unwrap();
            s.finish_pack_order(ACC, order).unwrap();
        }
        s.buy_normal(ACC, 5, 0, 3).unwrap();
        s.claim_memberships(ACC).unwrap();
        let offers = s.load_shop_state(ACC).unwrap().daily;
        assert_eq!(code(s.buy_normal(ACC, 5, 0, 1)), GameError::ShopLimitReached);
        assert_eq!(code(s.open_pack_order(ACC, weekly)), GameError::PackLimitReached);

        // Everything above happened a year ahead of the clock.
        let year = 365 * DAY_MS;
        sql(s, &format!("UPDATE shop_purchases SET reset_at_ms = reset_at_ms + {year} WHERE reset_at_ms > 0"));
        sql(s, &format!("UPDATE daily_shops SET reset_at_ms = reset_at_ms + {year}"));
        sql(s, &format!("UPDATE monthly_pays SET next_reward_at_ms = next_reward_at_ms + {year}"));
        assert_eq!(s.buy_normal(ACC, 5, 0, 1).unwrap().bought, 1);
        assert!(s.open_pack_order(ACC, weekly).is_ok());
        assert!(s.load_shop_state(ACC).unwrap().daily.daily_reset_time == offers.daily_reset_time);
        assert!(s.claim_memberships(ACC).is_ok(), "a year without crystals would be worse than one extra day");
        assert_eq!(code(s.claim_memberships(ACC)), GameError::NoMembershipReward);
    }

    #[test]
    fn an_order_waits_for_a_restart_and_for_room_in_the_wallet() {
        let f = fixture("order");
        let order = f.1.open_pack_order(ACC, 10).unwrap();
        let s = NormalizedStore::open(f.0.join("t.db")).unwrap();
        sql(&s, &format!("UPDATE accounts SET cash = {}", i32::MAX));
        assert_eq!(code(s.finish_pack_order(ACC, order)), GameError::TooMuchPaidCash);
        sql(&s, "UPDATE accounts SET cash = 0");
        assert_eq!(s.finish_pack_order(ACC, order).unwrap().sale.bought, 1, "the refusal was not counted");
    }

    #[test]
    fn a_new_game_starts_without_purchases_mails_and_items() {
        let f = fixture("new_game");
        let s = &f.1;
        give(s, 303, 5);
        s.send_mail(ACC, "t", "", &[Good::Gold(1)], 1).unwrap();
        s.buy_normal(ACC, 5, 0, 3).unwrap();
        s.buy_limited(ACC, 170, 1).unwrap();
        let old = s.open_pack_order(ACC, 2).unwrap();
        s.finish_pack_order(ACC, old).unwrap();
        s.gm_reset_account(ACC).unwrap();
        let bundle = s.load_account_bundle(ACC).unwrap();
        assert!(bundle.items.is_empty() && bundle.shop.lobbies.is_empty() && bundle.shop.memberships.is_empty());
        assert!(bundle.shop.packs.is_empty() && bundle.shop.limited.is_empty());
        assert_eq!((s.mail_count(ACC).unwrap(), bundle.account.gold), (0, 15_000));
        assert_eq!(s.buy_normal(ACC, 5, 0, 1).unwrap().bought, 1);
        assert!(s.open_pack_order(ACC, 10).unwrap() > old, "the game may still hold the old receipt");
    }

    #[test]
    fn a_season_pass_is_bought_once_and_weapons_arrive() {
        let f = fixture("season");
        let s = &f.1;
        let now = mission_tables().season_time().start;
        CLOCK.set(Some(now));
        let season = mission_tables().seasons(now).next().unwrap().id;
        let id = (1..400).find(|id| {
            shop_tables().pack(*id).is_some_and(|p| matches!(p.effect(), PackEffect::SeasonPass(x) if x == season))
        });
        let id = id.expect("the current season pass is on sale");
        let order = s.open_pack_order(ACC, id).unwrap();
        let bought = s.finish_pack_order(ACC, order).unwrap().season_id;
        let is_shown = |p: &SeasonPassData| p.season_id == bought && p.is_premium_season_pass;
        assert!(bought == season && s.season_passes(ACC).unwrap().iter().any(is_shown));
        assert_eq!(code(s.open_pack_order(ACC, id)), GameError::SeasonPassOwned);

        // This one is only offered after a contract with its weapon.
        assert_eq!(code(s.open_pack_order(ACC, 1096)), GameError::ShopNotActive);
        s.change(ACC, |tx, uid| offer_pack(tx, uid, true, 214502, now)).unwrap().unwrap();
        let order = s.open_pack_order(ACC, 1096).unwrap();
        let weapons = s.finish_pack_order(ACC, order).unwrap().sale.changes.weapons;
        assert_eq!((weapons.len(), weapons[0].inheritance_table_id, weapons[0].lv), (1, 214502, 1));
        assert_eq!(s.load_account_bundle(ACC).unwrap().weapons.len(), 1);
    }

    #[test]
    fn a_contract_opens_a_pack_for_a_day() {
        let (_dir, s) = crate::storage::test_support::store();
        let start = mission_tables().season_time().start;
        CLOCK.set(Some(start));
        let id = 1096;
        let contract = || s.change(ACC, |tx, uid| offer_pack(tx, uid, true, 214502, now_ms())).unwrap();
        let shown = || s.load_account_bundle(ACC).unwrap().missions.offers;
        assert_eq!(code(s.open_pack_order(ACC, id)), GameError::ShopNotActive);
        assert_eq!(s.change(ACC, |tx, uid| offer_pack(tx, uid, false, 214502, start)).unwrap(), None);
        let offer = contract().unwrap();
        assert_eq!((offer.iap_table_id, i64::from(offer.expired_time)), (id, start / 1000 + 86_400));
        assert_eq!((contract(), shown()), (None, vec![offer]));

        // Too late, but the next contract opens it again.
        CLOCK.set(Some(start + 86_400_000));
        assert!(shown().is_empty());
        assert_eq!(code(s.open_pack_order(ACC, id)), GameError::ShopNotActive);
        contract().unwrap();
        let order = s.open_pack_order(ACC, id).unwrap();
        s.finish_pack_order(ACC, order).unwrap();
        assert!(s.open_pack_order(ACC, id).is_err());
        CLOCK.set(Some(start + 900_000_000));
        assert_eq!(contract(), None, "sold out");
    }
}
