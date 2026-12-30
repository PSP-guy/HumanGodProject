//! Searching heroes and weapons, and hiring what was found.

use std::collections::HashSet;

use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{GachaInfoData, GachaWaitingGroupInfo, GachaWaitingInfo, RerollGachaWaitingInfo};
use crate::gacha_tables::{gacha_tables, Banner, Found, Pity, Price, DASH};
use crate::game_error::GameError;
use crate::growth_tables::growth_tables;
use crate::reset_clock::day_number;
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::{insert_hero, load_hero};
use crate::storage::item_ops::item_id;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::shop_ops::offer_pack;
use crate::storage::tutorial_ops;
use crate::storage::{now_ms, NormalizedStore};

/// The search of the tutorial shows its results as those of the normal one.
const NORMAL: i8 = 1;
/// The client takes a negative count for "already used up".
const DASH_USED_UP: i8 = -1;

/// What the client gets at login.
#[derive(Debug, Clone, Default)]
pub struct GachaState {
    pub points: GachaInfoData,
    pub groups: Vec<GachaWaitingGroupInfo>,
    pub dash: Vec<RerollGachaWaitingInfo>,
    pub dash_count: i8,
}

/// How the player pays: `EGachaConsumeType` and the index of the ticket.
#[derive(Debug, Clone, Copy)]
pub struct Payment {
    pub kind: i8,
    pub ticket_idx: i64,
}

#[derive(Debug)]
pub struct Search {
    pub paid: Changes,
    pub found: Vec<GachaWaitingInfo>,
    pub points: GachaInfoData,
}

struct Waiting {
    idx: i64,
    banner: i8,
    found: Found,
    contracted: bool,
}

/// Inborn and common traits as the client lists them, 0 = none.
fn traits(found: &Found) -> ([u16; 4], [u16; 6]) {
    let (mut inborn, mut common) = ([0; 4], [0; 6]);
    if !found.weapon {
        for (place, id) in inborn.iter_mut().zip(growth_tables().hero(found.id).map_or(&[][..], |g| &g.traits)) {
            *place = *id;
        }
        if let Some(r) = &found.recruit {
            (inborn[0], inborn[2]) = (r.personal, r.expert);
        }
        let known = found.recruit.as_ref().map_or(gacha_tables().guard_traits(found.id), |r| &r.common);
        for (place, id) in common.iter_mut().zip(known) {
            *place = *id;
        }
    }
    (inborn, common)
}

impl Waiting {
    /// Results stay until their banner ends.
    fn expires(&self) -> i64 {
        let tables = gacha_tables();
        if self.banner == DASH {
            return tables.dash.end;
        }
        tables.banners.get(&self.banner).map_or(0, |b| b.end)
    }

    fn info(&self) -> GachaWaitingInfo {
        let (inborn, common) = traits(&self.found);
        GachaWaitingInfo {
            waiting_idx: self.idx,
            hero_table_id: self.found.id,
            is_inheritance: self.found.weapon.into(),
            name_table_id: self.found.recruit.as_ref().map_or(0, |r| r.name),
            inherent_trait_id1: inborn[0],
            inherent_trait_id2: inborn[1],
            inherent_trait_id3: inborn[2],
            inherent_trait_id4: inborn[3],
            common_trait_id1: common[0],
            common_trait_id2: common[1],
            common_trait_id3: common[2],
            common_trait_id4: common[3],
            common_trait_id5: common[4],
            common_trait_id6: common[5],
            is_contract: self.contracted.into(),
            expired_date: self.expires(),
        }
    }

    fn dash_info(&self) -> RerollGachaWaitingInfo {
        let info = self.info();
        RerollGachaWaitingInfo {
            waiting_idx: info.waiting_idx,
            is_free: 1,
            hero_table_id: info.hero_table_id,
            name_table_id: info.name_table_id,
            inherent_trait_id1: info.inherent_trait_id1,
            inherent_trait_id2: info.inherent_trait_id2,
            inherent_trait_id3: info.inherent_trait_id3,
            inherent_trait_id4: info.inherent_trait_id4,
            common_trait_id1: info.common_trait_id1,
            common_trait_id2: info.common_trait_id2,
            common_trait_id3: info.common_trait_id3,
            common_trait_id4: info.common_trait_id4,
            common_trait_id5: info.common_trait_id5,
            common_trait_id6: info.common_trait_id6,
            expired_date: info.expired_date,
        }
    }
}

/// Everything found and not replaced yet, in the order of the results. Rows of an unknown banner are left out.
fn load_waiting(tx: &Transaction, uid: i64) -> Result<Vec<Waiting>> {
    let mut stmt = tx.prepare(
        "SELECT waiting_idx, banner, table_id, is_weapon, recruit_json, contracted
         FROM gacha_waiting WHERE uid = ?1 ORDER BY banner, waiting_idx",
    )?;
    let rows = stmt.query_map([uid], |r| {
        let recruit: Option<String> = r.get(4)?;
        // A mercenary whose roll cannot be read gets a new one instead of none.
        let id = r.get(2)?;
        let recruit = recruit
            .map(|json| serde_json::from_str(&json).ok().or_else(|| gacha_tables().recruit(id, false)))
            .unwrap_or_default();
        Ok(Waiting {
            idx: r.get(0)?,
            banner: r.get(1)?,
            found: Found { id, weapon: r.get(3)?, recruit },
            contracted: r.get(5)?,
        })
    })?;
    let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.retain(|w| w.banner == DASH || gacha_tables().banners.contains_key(&w.banner));
    Ok(rows)
}

/// Results of a new search take the place of the old ones, hired or not.
fn replace_waiting(tx: &Transaction, uid: i64, banner: i8, found: Vec<Found>) -> Result<Vec<Waiting>> {
    tx.execute("DELETE FROM gacha_waiting WHERE uid = ?1 AND banner = ?2", params![uid, banner])?;
    let stale =
        tx.prepare("SELECT 1 FROM gacha_waiting WHERE uid = ?1 AND banner = ?2")?.exists(params![uid, banner])?;
    anyhow::ensure!(!stale, "previous search still available");
    let save = |found: Found| {
        let recruit = found.recruit.as_ref().map(serde_json::to_string).transpose()?;
        super::write_one(
            tx,
            "INSERT INTO gacha_waiting (uid, banner, table_id, is_weapon, recruit_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![uid, banner, found.id, found.weapon, recruit],
        )?;
        Ok(Waiting { idx: tx.last_insert_rowid(), banner, found, contracted: false })
    };
    found.into_iter().map(save).collect()
}

fn load_pity(tx: &Transaction, uid: i64) -> Result<(Pity, Pity)> {
    tx.execute("INSERT OR IGNORE INTO gacha_progress (uid) VALUES (?1)", [uid])?;
    let sql = "SELECT normal5, normal4, pickup5, pickup4 FROM gacha_progress WHERE uid = ?1";
    Ok(tx.query_row(sql, [uid], |r| {
        let count = |column| Ok::<_, rusqlite::Error>(r.get::<_, i64>(column)?.clamp(0, u8::MAX.into()) as u32);
        Ok((Pity { five: count(0)?, four: count(1)? }, Pity { five: count(2)?, four: count(3)? }))
    })?)
}

fn save_pity(tx: &Transaction, uid: i64, (normal, pickup): (Pity, Pity)) -> Result<GachaInfoData> {
    super::write_one(
        tx,
        "UPDATE gacha_progress SET normal5 = ?1, normal4 = ?2, pickup5 = ?3, pickup4 = ?4 WHERE uid = ?5",
        params![normal.five, normal.four, pickup.five, pickup.four, uid],
    )?;
    Ok(points(normal, pickup))
}

fn points(normal: Pity, pickup: Pity) -> GachaInfoData {
    GachaInfoData {
        gacha_point_normal1: normal.five as u16,
        gacha_point_normal2: normal.four as u8,
        gacha_point_pickup1: pickup.five as u16,
        gacha_point_pickup2: pickup.four as u8,
        ..Default::default()
    }
}

/// Refreshes of the start dash used today, or that it is used up for good.
fn dash_count(tx: &Transaction, uid: i64, now: i64) -> Result<i8> {
    let sql = "SELECT dash_used, dash_day, dash_done FROM gacha_progress WHERE uid = ?1";
    let saved: Option<(i64, i64, bool)> =
        tx.query_row(sql, [uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    Ok(match saved {
        Some((.., true)) => DASH_USED_UP,
        Some((used, day, _)) if day == day_number(now) => used.clamp(0, i8::MAX.into()) as i8,
        _ => 0,
    })
}

pub(super) fn load_gacha(tx: &Transaction, uid: i64, now: i64) -> Result<GachaState> {
    let (normal, pickup) = load_pity(tx, uid)?;
    let mut state =
        GachaState { points: points(normal, pickup), dash_count: dash_count(tx, uid, now)?, ..Default::default() };
    for row in load_waiting(tx, uid)?.iter().filter(|w| w.expires() > now) {
        if row.banner == DASH {
            state.dash.push(row.dash_info());
            continue;
        }
        if state.groups.last().is_none_or(|g| g.gacha_table_group_id != row.banner) {
            state.groups.push(GachaWaitingGroupInfo { gacha_table_group_id: row.banner, ..Default::default() });
        }
        let group = state.groups.last_mut().context("a group was just added")?;
        group.gacha_waiting_infos.get_or_insert_default().push(Some(Box::new(row.info())));
    }
    Ok(state)
}

fn check_open(start: i64, end: i64, now: i64) -> Result<(), GameError> {
    if now < start {
        return Err(GameError::BannerNotStarted);
    }
    if now >= end {
        return Err(GameError::BannerOver);
    }
    Ok(())
}

fn open_banner(id: i8, now: i64) -> Result<&'static Banner, GameError> {
    let banner = gacha_tables().banners.get(&id).ok_or(GameError::UnknownBanner)?;
    check_open(banner.start, banner.end, now)?;
    Ok(banner)
}

fn pay(tx: &Transaction, uid: i64, how: Payment, price: Price, fits: impl Fn(i32) -> bool) -> Result<Changes> {
    match how.kind {
        1 => ledger::consume(tx, uid, &[Good::Gold(price.0.into())]),
        2 => ledger::consume_crystals(tx, uid, price.1),
        3 => {
            let id = item_id(tx, uid, how.ticket_idx)?;
            if !fits(id) {
                return Err(GameError::WrongGachaTicket.into());
            }
            ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])
        }
        _ => Err(GameError::WrongGachaCost.into()),
    }
}

/// Hands over what was found. A guard who is here already turns into material.
fn hire(tx: &Transaction, uid: i64, found: &Found) -> Result<Changes> {
    if found.weapon {
        return ledger::grant(tx, uid, &[Good::Weapon { id: found.id, count: 1 }]);
    }
    let changes = match &found.recruit {
        None => ledger::grant(tx, uid, &[Good::Hero { id: found.id, count: 1 }])?,
        Some(recruit) => {
            let idx = insert_hero(tx, uid, found.id, Some(recruit))?.ok_or(GameError::UnknownHeroId)?;
            Changes { heroes: vec![load_hero(tx, uid, idx)?], ..Default::default() }
        }
    };
    if !changes.heroes.is_empty() {
        let v = &gacha_tables().values;
        let sql =
            "SELECT COUNT(*) > ?2 + ?3 * (SELECT hero_expand FROM accounts WHERE uid = ?1) FROM heroes WHERE uid = ?1";
        if tx.query_row(sql, params![uid, v.hero_space, v.hero_space_step], |r| r.get(0))? {
            return Err(GameError::NoHeroSpace.into());
        }
    }
    Ok(changes)
}

impl NormalizedStore {
    /// `boost` multiplies the chance of an EX result; the original game has 1.
    pub fn search_gacha(
        &self,
        account_id: &str,
        banner_id: i8,
        how: Payment,
        discount: i64,
        boost: u32,
    ) -> Result<Search> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let banner = open_banner(banner_id, now)?;
            if discount != 0 {
                return Err(GameError::UnknownGachaDiscount.into());
            }
            let paid = pay(tx, uid, how, banner.price(), |id| banner.tickets.contains(&id))?;
            let owned: HashSet<i32> = tx
                .prepare(
                    "SELECT hero_table_id FROM heroes WHERE uid = ?1
                     UNION SELECT table_id FROM inheritances WHERE uid = ?1",
                )?
                .query_map([uid], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            count(tx, uid, Deed::Search, 1)?;
            let mut pity = load_pity(tx, uid)?;
            let counter = if banner.pickup { &mut pity.1 } else { &mut pity.0 };
            let found = gacha_tables().search(banner, counter, &owned, now, boost).context("a gacha pool is empty")?;
            let found = replace_waiting(tx, uid, banner_id, found)?;
            Ok(Search { paid, found: found.iter().map(Waiting::info).collect(), points: save_pity(tx, uid, pity)? })
        })
    }

    /// Hires one result. It stays in the list as taken, so asking again cannot pay or give twice.
    pub fn contract_gacha(&self, account_id: &str, waiting_idx: i64, how: Payment) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let row = load_waiting(tx, uid)?.into_iter().find(|w| w.idx == waiting_idx);
            let row = row.filter(|w| !w.contracted && w.banner != DASH).ok_or(GameError::WrongWaitingPlace)?;
            open_banner(row.banner, now_ms())?;
            let tables = gacha_tables();
            let price = tables.contract_price(&row.found).context("a result has no price")?;
            let rarity = tables.rarity(&row.found);
            let paid = pay(tx, uid, how, price, |id| tables.contract_tickets.get(&id) == Some(&rarity))?;
            let mut got = hire(tx, uid, &row.found)?;
            super::write_one(
                tx,
                "UPDATE gacha_waiting SET contracted = 1 WHERE waiting_idx = ?1 AND uid = ?2 AND contracted = 0",
                params![waiting_idx, uid],
            )?;
            tutorial_ops::after_hiring(tx, uid)?;
            got.items.splice(0..0, paid.items);
            let offers = offer_pack(tx, uid, row.found.weapon, row.found.id, now_ms())?.into_iter().collect();
            Ok(Changes { wealth: paid.wealth, offers, ..got })
        })
    }

    /// The first search of a new player always finds the heroes of the prologue. The client asks again at every login
    /// until the tutorial is over and must see the same results.
    pub fn tutorial_gacha(&self, account_id: &str) -> Result<Vec<GachaWaitingInfo>> {
        self.change(account_id, |tx, uid| {
            let step: u8 = tx.query_row("SELECT tutorial_step FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
            if step >= tutorial_ops::FINISHED {
                return Err(GameError::TutorialSearchDone.into());
            }
            let mut rows = load_waiting(tx, uid)?;
            rows.retain(|w| w.banner == NORMAL);
            if rows.is_empty() {
                let heroes = gacha_tables().prologue_heroes.iter();
                let found = heroes.map(|id| Found { id: *id, weapon: false, recruit: None }).collect();
                rows = replace_waiting(tx, uid, NORMAL, found)?;
            }
            Ok(rows.iter().map(Waiting::info).collect())
        })
    }

    /// New results for the free start dash, and how many refreshes are used today.
    pub fn refresh_dash(&self, account_id: &str) -> Result<(i8, Vec<RerollGachaWaitingInfo>)> {
        self.change(account_id, |tx, uid| {
            let (now, tables) = (now_ms(), gacha_tables());
            check_open(tables.dash.start, tables.dash.end, now)?;
            load_pity(tx, uid)?;
            let used = match dash_count(tx, uid, now)? {
                DASH_USED_UP => return Err(GameError::DashDone.into()),
                used if used >= tables.values.dash_refreshes => return Err(GameError::DashRefreshLimit.into()),
                used => used + 1,
            };
            let found = tables.search_dash().context("a gacha pool is empty")?;
            let found = replace_waiting(tx, uid, DASH, found)?;
            super::write_one(
                tx,
                "UPDATE gacha_progress SET dash_used = ?1, dash_day = ?2 WHERE uid = ?3",
                params![used, day_number(now), uid],
            )?;
            Ok((used, found.iter().map(Waiting::dash_info).collect()))
        })
    }

    /// Hires all results of the start dash for nothing. That is possible once.
    pub fn contract_dash(&self, account_id: &str) -> Result<(i8, Changes)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            check_open(gacha_tables().dash.start, gacha_tables().dash.end, now)?;
            if dash_count(tx, uid, now)? == DASH_USED_UP {
                return Err(GameError::DashDone.into());
            }
            let mut rows = load_waiting(tx, uid)?;
            rows.retain(|w| w.banner == DASH);
            if rows.is_empty() {
                return Err(GameError::WaitingListEmpty.into());
            }
            let mut all = Changes::default();
            for row in &rows {
                all.offers.extend(offer_pack(tx, uid, row.found.weapon, row.found.id, now)?);
                let got = hire(tx, uid, &row.found)?;
                all.heroes.extend(got.heroes);
                for item in got.items {
                    // Two copies of a hero pay the same material; the client wants its total once.
                    match all.items.iter_mut().find(|i| i.item_table_id == item.item_table_id) {
                        Some(old) => {
                            (old.count, old.changed_count) = (item.count, old.changed_count + item.changed_count)
                        }
                        None => all.items.push(item),
                    }
                }
            }
            let removed = tx.execute("DELETE FROM gacha_waiting WHERE uid = ?1 AND banner = ?2", params![uid, DASH])?;
            anyhow::ensure!(removed == rows.len(), "incomplete dash claim");
            super::write_one(tx, "UPDATE gacha_progress SET dash_done = 1 WHERE uid = ?1", [uid])?;
            Ok((DASH_USED_UP, all))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gacha_tables::Recruit;
    use crate::storage::test_support::*;

    const GOLD: Payment = Payment { kind: 1, ticket_idx: 0 };
    const CRYSTALS: Payment = Payment { kind: 2, ticket_idx: 0 };

    fn ticket(idx: i64) -> Payment {
        Payment { kind: 3, ticket_idx: idx }
    }

    fn rich() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        s.current_wealth(ACC).unwrap();
        set(&s, "UPDATE accounts SET gold = 1000000000, cash = 0, cash_free = 100000");
        (dir, s)
    }

    fn wealth(s: &NormalizedStore) -> (i64, i32) {
        let a = s.load_account_bundle(ACC).unwrap().account;
        (a.gold, a.cash_free)
    }

    /// Puts one result into the list and returns its index.
    fn waiting(s: &NormalizedStore, banner: i8, id: i32, weapon: bool, recruit: Option<Recruit>) -> i64 {
        s.change(ACC, |tx, uid| Ok(replace_waiting(tx, uid, banner, vec![Found { id, weapon, recruit }])?[0].idx))
            .unwrap()
    }

    #[test]
    fn a_search_costs_once_and_survives_a_login() {
        let (_dir, s) = rich();
        let first = s.search_gacha(ACC, 1, GOLD, 0, 1).unwrap();
        assert_eq!((first.found.len(), first.paid.wealth.changed_gold), (5, -200_000));
        s.search_gacha(ACC, 1, CRYSTALS, 0, 1).unwrap();
        let idx = give(&s, 301, 1);
        let last = s.search_gacha(ACC, 1, ticket(idx), 0, 1).unwrap();
        assert_eq!((wealth(&s), count_of(&s, 301)), ((999_800_000, 99_670), 0));
        let saved = s.load_account_bundle(ACC).unwrap().gacha;
        assert_eq!(saved.points, last.points);
        assert_eq!((saved.groups.len(), saved.groups[0].gacha_table_group_id), (1, 1));
        let shown: Vec<_> =
            saved.groups[0].gacha_waiting_infos.iter().flatten().flatten().map(|w| *w.clone()).collect();
        assert_eq!(shown, last.found);
    }

    #[test]
    fn a_refused_search_changes_nothing() {
        let (_dir, s) = rich();
        let (pickup, gift) = (give(&s, 302, 1), give(&s, 1002, 1));
        let search = |banner, how, discount| refusal(s.search_gacha(ACC, banner, how, discount, 1));
        assert_eq!(search(1, ticket(pickup), 0), GameError::WrongGachaTicket);
        assert_eq!(search(1, ticket(gift), 0), GameError::WrongGachaTicket);
        assert_eq!(search(1, ticket(987), 0), GameError::NotEnoughItems);
        assert_eq!(search(1, Payment { kind: 0, ticket_idx: 0 }, 0), GameError::WrongGachaCost);
        assert_eq!(search(1, GOLD, 5), GameError::UnknownGachaDiscount);
        assert_eq!([0, 17, 18, 99].map(|b| search(b, GOLD, 0)), [GameError::UnknownBanner; 4]);
        assert_eq!(wealth(&s), (1_000_000_000, 100_000));
        set(&s, "UPDATE accounts SET gold = 199999, cash_free = 329");
        assert_eq!(search(1, GOLD, 0), GameError::NotEnoughGold);
        assert_eq!(search(1, CRYSTALS, 0), GameError::NotEnoughCash);
        let saved = s.load_account_bundle(ACC).unwrap();
        assert_eq!((saved.gacha.groups.len(), saved.gacha.points, count_of(&s, 302)), (0, GachaInfoData::default(), 1));
    }

    #[test]
    fn banners_open_and_close_on_time() {
        let banner = &gacha_tables().banners[&2];
        assert_eq!(open_banner(2, banner.start - 1).err(), Some(GameError::BannerNotStarted));
        assert!(open_banner(2, banner.start).is_ok() && open_banner(2, banner.end - 1).is_ok());
        assert_eq!(open_banner(2, banner.end).err(), Some(GameError::BannerOver));

        let (_dir, s) = rich();
        let old = waiting(&s, 4, 72, false, None);
        waiting(&s, 1, 2, false, None);
        // The client drops results of a finished banner as well.
        let shown = |now| s.change(ACC, |tx, uid| load_gacha(tx, uid, now)).unwrap().groups.len();
        let end = gacha_tables().banners[&4].end;
        assert_eq!((shown(end - 1), shown(end)), (2, 1));
        if now_ms() >= end {
            assert_eq!(refusal(s.contract_gacha(ACC, old, GOLD)), GameError::BannerOver);
        }
    }

    #[test]
    fn the_guarantee_counts_normal_and_pickup_searches_apart() {
        let (_dir, s) = rich();
        s.change(ACC, |tx, uid| {
            load_pity(tx, uid)?;
            save_pity(tx, uid, (Pity { five: 49, four: 3 }, Pity { five: 7, four: 4 }))
        })
        .unwrap();
        let done = s.search_gacha(ACC, 1, GOLD, 0, 1).unwrap();
        let best = |w: &GachaWaitingInfo| {
            let found = Found { id: w.hero_table_id, weapon: w.is_inheritance != 0, recruit: None };
            gacha_tables().rarity(&found) == 5
        };
        assert!(best(&done.found[0]));
        assert!(done.points.gacha_point_normal1 <= 4);
        assert_eq!((done.points.gacha_point_pickup1, done.points.gacha_point_pickup2), (7, 4));
    }

    #[test]
    fn a_contract_pays_the_shown_rarity_once() {
        let (_dir, s) = rich();
        let idx = waiting(&s, 1, 2, false, None);
        let got = s.contract_gacha(ACC, idx, GOLD).unwrap();
        let price = gacha_tables().contract_price(&Found { id: 2, weapon: false, recruit: None }).unwrap();
        assert_eq!((got.heroes[0].hero_table_id, -got.wealth.changed_gold), (2, i64::from(price.0)));
        let traits = got.heroes[0].hero_capability_data.as_ref().unwrap().common_trait_datas.as_ref().unwrap();
        let known: Vec<_> = traits.iter().flatten().map(|t| t.trait_id).collect();
        assert_eq!(known, gacha_tables().guard_traits(2));
        assert_eq!(refusal(s.contract_gacha(ACC, idx, GOLD)), GameError::WrongWaitingPlace);
        assert_eq!(refusal(s.contract_gacha(ACC, 999, GOLD)), GameError::WrongWaitingPlace);

        // The second copy is material.
        let idx = waiting(&s, 1, 2, false, None);
        let got = s.contract_gacha(ACC, idx, CRYSTALS).unwrap();
        assert!(got.heroes.is_empty() && got.items.len() == 1 && got.wealth.changed_cash_free == -price.1);

        let sword = waiting(&s, 1, 201_502, true, None);
        let wrong = give(&s, 314, 1);
        assert_eq!(refusal(s.contract_gacha(ACC, sword, ticket(wrong))), GameError::WrongGachaTicket);
        let right = give(&s, 315, 1);
        let got = s.contract_gacha(ACC, sword, ticket(right)).unwrap();
        assert_eq!((got.weapons.len(), got.items[0].item_table_id, got.items[0].count), (1, 315, 0));
        assert_eq!(got.wealth.changed_gold, 0);
    }

    #[test]
    fn a_failed_contract_can_be_repeated() {
        let (_dir, s) = rich();
        let idx = waiting(&s, 1, 2, false, None);
        set(&s, "UPDATE accounts SET gold = 0");
        assert_eq!(refusal(s.contract_gacha(ACC, idx, GOLD)), GameError::NotEnoughGold);
        assert_eq!(s.contract_gacha(ACC, idx, CRYSTALS).unwrap().heroes.len(), 1);
    }

    #[test]
    fn every_mercenary_is_somebody_else() {
        let (_dir, s) = rich();
        let tables = gacha_tables();
        let mut rolls = std::iter::repeat_with(|| tables.recruit(501, true).unwrap());
        let ex = rolls.find(|r| tables.hero_rarity(501, Some(r)) == 5).unwrap();
        let plain = gacha_tables().recruit(501, false).unwrap();
        let mut hired = Vec::new();
        for (recruit, rarity, price) in [(ex, 5, -650_000), (plain, 1, -7000)] {
            let idx = waiting(&s, 1, 501, false, Some(recruit.clone()));
            let got = s.contract_gacha(ACC, idx, GOLD).unwrap();
            let hero = got.heroes[0].clone();
            assert_eq!((hero.rarity_level, hero.name_table_id, got.wealth.changed_gold), (rarity, recruit.name, price));
            let capability = hero.hero_capability_data.as_ref().unwrap();
            let ids = |list: &Option<Vec<Option<Box<crate::dto::HeroTraitData>>>>| -> Vec<u16> {
                list.iter().flatten().flatten().map(|t| t.trait_id).collect()
            };
            assert_eq!(ids(&capability.common_trait_datas), recruit.common);
            let inborn = ids(&capability.inherent_trait_datas);
            assert!(inborn.contains(&recruit.personal) && inborn.contains(&recruit.expert) && inborn.len() == 3);
            hired.push(hero);
        }
        assert_eq!([0, 1].map(|i| saved_hero(&s, hired[i].hero_idx)), [hired[0].clone(), hired[1].clone()]);
        // Other sources give mercenaries as well.
        assert_eq!(grant(&s, Good::Hero { id: 501, count: 3 }).heroes.len(), 3);
    }

    #[test]
    fn a_full_house_takes_no_more_heroes_and_no_money() {
        let (_dir, s) = rich();
        grant(&s, Good::Hero { id: 501, count: 298 });
        let idx = waiting(&s, 1, 2, false, None);
        assert_eq!(refusal(s.contract_gacha(ACC, idx, GOLD)), GameError::NoHeroSpace);
        assert_eq!(wealth(&s).0, 1_000_000_000);
        set(&s, "UPDATE accounts SET hero_expand = 1");
        assert!(s.contract_gacha(ACC, idx, GOLD).is_ok());
        // Copies need no room.
        set(&s, "UPDATE accounts SET hero_expand = 0");
        let idx = waiting(&s, 1, 2, false, None);
        assert!(s.contract_gacha(ACC, idx, GOLD).unwrap().heroes.is_empty());
    }

    #[test]
    fn the_tutorial_search_stays_the_same_until_the_end() {
        let (_dir, s) = store();
        let first = s.tutorial_gacha(ACC).unwrap();
        assert_eq!(first.iter().map(|w| w.hero_table_id).collect::<Vec<_>>(), gacha_tables().prologue_heroes);
        s.contract_gacha(ACC, first[0].waiting_idx, CRYSTALS).unwrap();
        let again = s.tutorial_gacha(ACC).unwrap();
        assert_eq!((again[0].is_contract, again[1].clone()), (1, first[1].clone()));
        s.add_tutorial_heroes(ACC, &[10, 12, 17]).unwrap();
        s.tutorial_gacha(ACC).unwrap();
        s.contract_gacha(ACC, first[4].waiting_idx, CRYSTALS).unwrap();
        assert_eq!(refusal(s.tutorial_gacha(ACC)), GameError::TutorialSearchDone);
    }

    #[test]
    fn the_start_dash_is_free_and_ends_for_good() {
        let (_dir, s) = store();
        let before = wealth(&s);
        assert_eq!(refusal(s.contract_dash(ACC)), GameError::WaitingListEmpty);
        s.refresh_dash(ACC).unwrap();
        let (count, found) = s.refresh_dash(ACC).unwrap();
        assert_eq!((count, found.len()), (2, 5));
        assert!(found.iter().all(|w| w.is_free == 1 && w.expired_date > now_ms()));
        assert_eq!(refusal(s.contract_gacha(ACC, found[0].waiting_idx, GOLD)), GameError::WrongWaitingPlace);
        let saved = s.load_account_bundle(ACC).unwrap().gacha;
        assert_eq!((saved.dash_count, saved.dash, saved.groups.len()), (2, found.clone(), 0));

        set(&s, "UPDATE gacha_progress SET dash_used = 100");
        assert_eq!(refusal(s.refresh_dash(ACC)), GameError::DashRefreshLimit);
        set(&s, "UPDATE gacha_progress SET dash_day = dash_day - 1");
        let (count, found) = s.refresh_dash(ACC).unwrap();
        assert_eq!(count, 1);

        let (count, got) = s.contract_dash(ACC).unwrap();
        let ids: Vec<_> = found.iter().map(|w| w.hero_table_id).collect();
        assert!(count < 0 && got.heroes.iter().all(|h| ids.contains(&h.hero_table_id)));
        assert_eq!(s.load_account_bundle(ACC).unwrap().heroes.len(), 1 + got.heroes.len());
        assert_eq!(
            (refusal(s.refresh_dash(ACC)), refusal(s.contract_dash(ACC))),
            (GameError::DashDone, GameError::DashDone)
        );
        let saved = s.load_account_bundle(ACC).unwrap().gacha;
        assert!(saved.dash_count < 0 && saved.dash.is_empty());
        assert_eq!(wealth(&s), before);
    }

    #[test]
    fn copies_in_one_start_dash_become_material() {
        let (_dir, s) = store();
        s.change(ACC, |tx, uid| {
            load_pity(tx, uid)?;
            replace_waiting(tx, uid, DASH, vec![Found { id: 2, weapon: false, recruit: None }; 5])
        })
        .unwrap();
        let (_, got) = s.contract_dash(ACC).unwrap();
        let (id, each) = crate::item_tables::item_tables().duplicate_hero(2).unwrap();
        assert_eq!((got.heroes.len(), got.items.len(), got.items[0].item_table_id), (1, 1, id));
        assert_eq!((got.items[0].count, got.items[0].changed_count), (each * 4, each * 4));
    }

    #[test]
    fn a_damaged_result_does_not_lock_the_save() {
        let (_dir, s) = rich();
        let idx = waiting(&s, 1, 501, false, gacha_tables().recruit(501, true));
        set(&s, "UPDATE gacha_waiting SET recruit_json = '{broken'; INSERT INTO gacha_waiting (uid, banner, table_id) SELECT uid, 77, 2 FROM accounts; UPDATE gacha_progress SET normal5 = -4, pickup5 = 9999");
        assert_eq!(s.load_account_bundle(ACC).unwrap().gacha.groups.len(), 1);
        assert_eq!(s.contract_gacha(ACC, idx, GOLD).unwrap().heroes.len(), 1);
        assert!(s.search_gacha(ACC, 1, GOLD, 0, 1).is_ok());
    }
}
