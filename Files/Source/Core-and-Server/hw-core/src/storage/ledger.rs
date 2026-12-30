//! The only place that adds or removes what the player owns.
//! Every change is all or nothing: one invalid line refuses the whole request, and the caller's
//! transaction is dropped without a trace. Shops, mails, missions and battles all go through here.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use crate::dto::ShopLimitedInAppItemData;
use crate::dto::{ChangedHeroAccessoryData, ChangedItemData, HeroData, InheritanceData, ResultWealthData};
use crate::gacha_tables::gacha_tables;
use crate::game_error::GameError;
use crate::game_tables::tables;
use crate::growth_tables::growth_tables;
use crate::item_tables::{item_tables, Options};
use crate::shop_tables::shop_tables;
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::{insert_hero, load_hero};
use crate::storage::item_ops::contents;
use crate::storage::now_ms;

/// Something that can be given or taken. Stored as JSON in mails, so names must stay stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Good {
    Gold(i64),
    Cash(i32),
    CashFree(i32),
    Item {
        id: i32,
        count: i32,
    },
    /// Only the first copy of a guard is a hero, the others become material.
    Hero {
        id: i32,
        count: i32,
    },
    /// Weapons and stigmata.
    Weapon {
        id: i32,
        count: i32,
    },
    /// Weapons whose skill is above the first level. The game itself never gives these.
    RaisedWeapon {
        id: i32,
        count: i32,
        skill_lv: u8,
    },
    /// Stigmata whose options are not left to chance. The game itself never gives these.
    ChosenStigma {
        id: i32,
        count: i32,
        options: Options,
    },
    Accessory {
        id: i32,
        count: i32,
    },
    /// A main menu background, owned once.
    Lobby(i32),
}

/// Every weapon and mercenary is a row of its own, so one request must not create an absurd number of them.
const MAX_ROWS: i64 = 1000;

/// New totals and differences, in the form the client expects.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub wealth: ResultWealthData,
    pub items: Vec<ChangedItemData>,
    pub heroes: Vec<HeroData>,
    pub weapons: Vec<InheritanceData>,
    pub accessories: Vec<ChangedHeroAccessoryData>,
    pub lobbies: Vec<u16>,
    /// Packs that are for sale from now on, for a while.
    pub offers: Vec<ShopLimitedInAppItemData>,
}

impl Changes {
    /// Adds what was paid just before, so the client sees the difference of both.
    pub(super) fn after_paying(mut self, paid: Self) -> Self {
        self.items.splice(0..0, paid.items);
        self.wealth.changed_gold += paid.wealth.changed_gold;
        self.wealth.changed_cash += paid.wealth.changed_cash;
        self.wealth.changed_cash_free += paid.wealth.changed_cash_free;
        self
    }
}

/// Id, level of the skill and the options, unless they are left to chance.
type Piece = (i32, u8, Option<Options>);

#[derive(Default)]
struct Sum {
    gold: i64,
    cash: i64,
    cash_free: i64,
    items: BTreeMap<i32, i64>,
    heroes: BTreeMap<i32, i64>,
    weapons: BTreeMap<Piece, i64>,
    accessories: BTreeMap<i32, i64>,
    lobbies: BTreeMap<i32, i64>,
}

/// Adds up repeated lines. Refuses zero, negative and overflowing amounts.
fn total(goods: &[Good]) -> Result<Sum, GameError> {
    let mut sum = Sum::default();
    for good in goods {
        let (slot, amount) = match *good {
            Good::Gold(n) => (&mut sum.gold, n),
            Good::Cash(n) => (&mut sum.cash, n.into()),
            Good::CashFree(n) => (&mut sum.cash_free, n.into()),
            Good::Item { id, count } => (sum.items.entry(id).or_default(), count.into()),
            Good::Hero { id, count } => (sum.heroes.entry(id).or_default(), count.into()),
            Good::Weapon { id, count } => (sum.weapons.entry((id, 1, None)).or_default(), count.into()),
            Good::RaisedWeapon { id, count, skill_lv } => {
                (sum.weapons.entry((id, skill_lv, None)).or_default(), count.into())
            }
            Good::ChosenStigma { id, count, options } => {
                (sum.weapons.entry((id, 1, Some(options))).or_default(), count.into())
            }
            Good::Accessory { id, count } => (sum.accessories.entry(id).or_default(), count.into()),
            Good::Lobby(id) => (sum.lobbies.entry(id).or_default(), 1),
        };
        if amount <= 0 {
            return Err(GameError::InvalidValues);
        }
        *slot = slot.checked_add(amount).ok_or(GameError::InvalidValues)?;
    }
    Ok(sum)
}

/// Checks what `grant` can check without a save.
pub fn validate(goods: &[Good]) -> Result<(), GameError> {
    let sum = total(goods)?;
    let shops = shop_tables();
    if !sum.items.keys().all(|id| tables().item_name(*id).is_some()) {
        return Err(GameError::UnknownItem);
    }
    if !sum.heroes.keys().all(|id| tables().hero(*id).is_some()) {
        return Err(GameError::UnknownHeroId);
    }
    if !sum.weapons.keys().all(|(id, ..)| item_tables().is_equipment(*id)) {
        return Err(GameError::UnknownWeapon);
    }
    let is_possible = |&(id, lv, options): &Piece| {
        (1..=growth_tables().max_skill_of_weapon(id)).contains(&lv)
            && options.is_none_or(|o| item_tables().options_fit(id, &o))
    };
    if !sum.weapons.keys().all(is_possible) {
        return Err(GameError::InvalidValues);
    }
    if !sum.accessories.keys().all(|id| shops.accessories.contains(id)) {
        return Err(GameError::UnknownAccessory);
    }
    if !sum.lobbies.keys().all(|id| shops.lobbies.contains(id)) {
        return Err(GameError::UnknownLobby);
    }
    let mercenaries = sum.heroes.iter().filter(|h| gacha_tables().is_mercenary(*h.0)).map(|h| h.1);
    if sum.weapons.values().chain(mercenaries).sum::<i64>() > MAX_ROWS {
        return Err(GameError::InvalidValues);
    }
    Ok(())
}

/// Some boxes never reach the bag: the player gets what is inside.
fn open_instant_boxes(goods: &[Good]) -> Result<Vec<Good>, GameError> {
    let mut opened = Vec::new();
    for good in goods {
        let instant = match *good {
            Good::Item { id, count } => item_tables().item_box(id).filter(|b| b.instant).map(|b| (b, count)),
            _ => None,
        };
        match instant {
            Some((_, count)) if i64::from(count) > MAX_ROWS => return Err(GameError::InvalidValues),
            Some((item_box, count)) => opened.extend(contents(item_box, count, &[], 0)?),
            None => opened.push(*good),
        }
    }
    Ok(opened)
}

pub fn grant(tx: &Transaction, uid: i64, goods: &[Good]) -> Result<Changes> {
    validate(goods)?;
    let goods = &open_instant_boxes(goods)?;
    validate(goods)?;
    let mut sum = total(goods)?;
    let heroes = add_heroes(tx, uid, &mut sum)?;
    let mut changes = apply(tx, uid, &sum, 1)?;
    changes.heroes = heroes;
    changes.weapons = add_weapons(tx, uid, &sum.weapons)?;
    changes.accessories = add_accessories(tx, uid, &sum.accessories)?;
    for id in sum.lobbies.into_keys() {
        let added = tx.execute("INSERT OR IGNORE INTO lobbies (uid, lobby_id) VALUES (?1, ?2)", params![uid, id])?;
        if added == 0 {
            return Err(GameError::LobbyOwned.into());
        }
        changes.lobbies.push(id as u16);
    }
    Ok(changes)
}

/// Money and items only. Weapons are taken apart one by one, heroes, accessories and lobbies are never spent.
pub fn consume(tx: &Transaction, uid: i64, goods: &[Good]) -> Result<Changes> {
    let sum = total(goods)?;
    if !(sum.heroes.is_empty() && sum.weapons.is_empty() && sum.accessories.is_empty() && sum.lobbies.is_empty()) {
        return Err(GameError::InvalidValues.into());
    }
    let changes = apply(tx, uid, &sum, -1)?;
    count(tx, uid, Deed::SpendGold, sum.gold)?;
    count(tx, uid, Deed::SpendCrystals, sum.cash + sum.cash_free)?;
    Ok(changes)
}

/// Takes free crystals first and paid ones for the rest.
pub fn consume_crystals(tx: &Transaction, uid: i64, amount: i32) -> Result<Changes> {
    let free: i32 = tx.query_row("SELECT cash_free FROM accounts WHERE uid = ?1", params![uid], |r| r.get(0))?;
    let from_free = amount.min(free.max(0));
    let parts = [Good::CashFree(from_free), Good::Cash(amount - from_free)];
    let parts: Vec<_> = parts.into_iter().filter(|g| !matches!(g, Good::Cash(0) | Good::CashFree(0))).collect();
    consume(tx, uid, &parts)
}

/// Adds the guards that are missing and counts every other copy as its material. Every mercenary is a person of its own.
fn add_heroes(tx: &Transaction, uid: i64, sum: &mut Sum) -> Result<Vec<HeroData>> {
    let mut added = Vec::new();
    for (&id, &count) in &sum.heroes {
        if gacha_tables().is_mercenary(id) {
            for _ in 0..count {
                let idx = insert_hero(tx, uid, id, gacha_tables().recruit(id, true).as_ref())?;
                added.push(load_hero(tx, uid, idx.ok_or(GameError::UnknownHeroId)?)?);
            }
            continue;
        }
        let new = insert_hero(tx, uid, id, None)?;
        if let Some(idx) = new {
            added.push(load_hero(tx, uid, idx)?);
        }
        if let Some((item, amount)) = item_tables().duplicate_hero(id) {
            let copies = count - i64::from(new.is_some());
            if copies > 0 {
                let slot = sum.items.entry(item).or_default();
                *slot = copies
                    .checked_mul(amount.into())
                    .and_then(|n| slot.checked_add(n))
                    .ok_or(GameError::TooManyItems)?;
            }
        }
    }
    Ok(added)
}

fn add_weapons(tx: &Transaction, uid: i64, weapons: &BTreeMap<Piece, i64>) -> Result<Vec<InheritanceData>> {
    let mut added = Vec::new();
    for (&(id, skill_lv, options), &amount) in weapons {
        count(tx, uid, if item_tables().is_stigma(id) { Deed::GetStigma } else { Deed::GetWeapon }, amount)?;
        for _ in 0..amount {
            let [one, two, three] = options.unwrap_or_else(|| item_tables().roll_options(id));
            super::write_one(
                tx,
                "INSERT INTO inheritances (uid, table_id, option1_id, option1_value, option2_id, option2_value,
                     option3_id, option3_value, skill_lv) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![uid, id, one.0, one.1, two.0, two.1, three.0, three.1, skill_lv],
            )?;
            added.push(InheritanceData {
                inheritance_idx: tx.last_insert_rowid(),
                inheritance_table_id: id,
                lv: 1,
                skill_lv,
                random_option_id1: one.0,
                random_option_value1: one.1,
                random_option_id2: two.0,
                random_option_value2: two.1,
                random_option_id3: three.0,
                random_option_value3: three.1,
                ..Default::default()
            });
        }
    }
    Ok(added)
}

fn add_accessories(
    tx: &Transaction,
    uid: i64,
    accessories: &BTreeMap<i32, i64>,
) -> Result<Vec<ChangedHeroAccessoryData>> {
    let mut changed = Vec::new();
    for (&id, &amount) in accessories {
        let have: Option<i64> = tx
            .query_row("SELECT count FROM accessories WHERE uid = ?1 AND table_id = ?2", params![uid, id], |r| r.get(0))
            .optional()?;
        let (lack, excess) = (GameError::NotEnoughItems, GameError::TooManyItems);
        let count = moved(have.unwrap_or(0), amount, i32::MAX.into(), lack, excess)?;
        super::write_one(
            tx,
            "INSERT INTO accessories (uid, table_id, count) VALUES (?1, ?2, ?3)
             ON CONFLICT(uid, table_id) DO UPDATE SET count = excluded.count",
            params![uid, id, count],
        )?;
        changed.push(ChangedHeroAccessoryData {
            accessory_table_id: id as u16,
            count: count as i32,
            changed_count: amount as i32,
        });
    }
    Ok(changed)
}

/// `have` changed by `delta`, refused below zero and above what the client can store.
fn moved(have: i64, delta: i64, max: i64, lack: GameError, excess: GameError) -> Result<i64, GameError> {
    match have.checked_add(delta) {
        Some(n) if delta < 0 && n < 0 => Err(lack),
        Some(n) if delta <= 0 || n <= max => Ok(n),
        _ => Err(excess),
    }
}

fn apply(tx: &Transaction, uid: i64, sum: &Sum, sign: i64) -> Result<Changes> {
    let (gold, cash, cash_free): (i64, i64, i64) =
        tx.query_row("SELECT gold, cash, cash_free FROM accounts WHERE uid = ?1", params![uid], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let int = i64::from(i32::MAX);
    let new_gold = moved(gold, sign * sum.gold, i64::MAX, GameError::NotEnoughGold, GameError::TooMuchGold)?;
    let new_cash = moved(cash, sign * sum.cash, int, GameError::NotEnoughCash, GameError::TooMuchPaidCash)?;
    let new_free = moved(cash_free, sign * sum.cash_free, int, GameError::NotEnoughCash, GameError::TooMuchFreeCash)?;
    super::write_one(
        tx,
        "UPDATE accounts SET gold = ?1, cash = ?2, cash_free = ?3, updated_at_ms = ?4 WHERE uid = ?5",
        params![new_gold, new_cash, new_free, now_ms(), uid],
    )?;

    let mut items = Vec::new();
    for (&id, &amount) in &sum.items {
        let have: Option<i64> = tx
            .query_row("SELECT count FROM items WHERE uid = ?1 AND item_table_id = ?2", params![uid, id], |r| r.get(0))
            .optional()?;
        let count = moved(have.unwrap_or(0), sign * amount, int, GameError::NotEnoughItems, GameError::TooManyItems)?;
        // Rows stay at zero, so an item keeps its index for the client.
        let item_idx = tx.query_row(
            "INSERT INTO items (uid, item_table_id, count) VALUES (?1, ?2, ?3)
             ON CONFLICT(uid, item_table_id) DO UPDATE SET count = excluded.count RETURNING item_idx",
            params![uid, id, count],
            |r| r.get(0),
        )?;
        items.push(ChangedItemData {
            item_idx,
            item_table_id: id,
            count: count as i32,
            changed_count: (sign * amount) as i32,
        });
    }
    Ok(Changes {
        wealth: ResultWealthData {
            gold: new_gold,
            changed_gold: new_gold - gold,
            cash: new_cash as i32,
            changed_cash: (new_cash - cash) as i32,
            cash_free: new_free as i32,
            changed_cash_free: (new_free - cash_free) as i32,
        },
        items,
        ..Default::default()
    })
}
