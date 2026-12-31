//! Special operations (BackStory in the client). The fastest victory in a battle decides how quickly its reward
//! collects. One battle collects at a time, for one week at most, also while the game is closed.

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::{BackSoryStageData, BackStoryLimitedShopInfo};
use crate::game_error::GameError;
use crate::mode_tables::{mode_tables, StoryBattle, StoryOffer};
use crate::reset_clock::day_number;
use crate::shop_tables::signed_count;
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::shop_ops::{counts, deliver, Counter};
use crate::storage::{byte, now_ms, word, NormalizedStore};

const HOUR_MS: i64 = 3_600_000;
/// Purchases are counted under this name.
pub(super) const SHOP: &str = "back_story";

#[derive(Debug, Clone, Default)]
pub struct StoryState {
    /// The battle whose reward is collecting, 0 for none, and since when.
    pub battle: u16,
    pub since: i64,
    /// Used today.
    pub boosts: u8,
    pub clears: Vec<BackSoryStageData>,
}

pub(super) fn load_story(conn: &Connection, uid: i64, now: i64) -> Result<StoryState> {
    let mut stmt = conn.prepare("SELECT battle_id, clear_round FROM story_clears WHERE uid = ?1 ORDER BY battle_id")?;
    let clears =
        stmt.query_map([uid], |r| Ok(BackSoryStageData { ex_battle_table_id: word(r, 0)?, clear_round: byte(r, 1)? }))?;
    let mut clears: Vec<_> = clears.collect::<rusqlite::Result<_>>()?;
    clears.retain(|c| mode_tables().story_battles.contains_key(&c.ex_battle_table_id));
    let sql = "SELECT story_battle, story_at_ms, story_boost_day, story_boosts FROM accounts WHERE uid = ?1";
    let (battle, since, day, boosts): (_, i64, i64, _) =
        conn.query_row(sql, [uid], |r| Ok((word(r, 0)?, r.get(1)?, r.get(2)?, byte(r, 3)?)))?;
    let known = clears.iter().any(|c| c.ex_battle_table_id == battle);
    Ok(StoryState {
        battle: if known { battle } else { 0 },
        // A time ahead means the clock was set back.
        since: if known { since.min(now) } else { now },
        boosts: if day == day_number(now) { boosts } else { 0 },
        clears,
    })
}

impl StoryState {
    fn round_of(&self, battle: u16) -> Option<u8> {
        self.clears.iter().find(|c| c.ex_battle_table_id == battle).map(|c| c.clear_round)
    }

    fn collected(&self, elapsed_ms: i64) -> Option<Good> {
        let count = battle(self.battle).ok()?.collected(self.round_of(self.battle)?, elapsed_ms);
        (count > 0).then_some(Good::Item { id: battle(self.battle).ok()?.item, count })
    }

    /// Pays what the current battle has collected and lets `next` start from zero.
    fn switch(&self, tx: &Transaction, uid: i64, next: u16, now: i64) -> Result<Changes> {
        let paid = ledger::grant(tx, uid, self.collected(now - self.since).as_slice())?;
        let sql = "UPDATE accounts SET story_battle = ?1, story_at_ms = ?2 WHERE uid = ?3";
        tx.execute(sql, params![next, now, uid])?;
        Ok(paid)
    }
}

fn battle(id: u16) -> Result<&'static StoryBattle, GameError> {
    mode_tables().story_battles.get(&id).ok_or(GameError::UnknownStoryBattle)
}

/// Limited goods of a shop in the order of the tables, with the number of purchases.
fn shop_info(conn: &Connection, uid: i64, story: u16, limited: &[StoryOffer]) -> Result<BackStoryLimitedShopInfo> {
    let bought = counts(conn, uid, SHOP, now_ms())?;
    let count = |o: &StoryOffer| signed_count(bought.get(&goods_id(story, o.id)).copied().unwrap_or(0));
    Ok(BackStoryLimitedShopInfo { shop_table_id: story, buy_cnts: Some(limited.iter().map(count).collect()) })
}

fn goods_id(story: u16, offer: u16) -> i32 {
    i32::from(story) * 1000 + i32::from(offer)
}

/// A victory.
#[derive(Debug)]
pub struct StoryEnd {
    /// The fastest one, which may be an earlier one.
    pub best: BackSoryStageData,
    pub changes: Changes,
    /// If the reward starts to collect now, the client takes this as its time.
    pub at_ms: i64,
}

/// How a reward was collected.
#[derive(Debug)]
pub struct StoryPaid {
    pub changes: Changes,
    pub state: StoryState,
}

impl NormalizedStore {
    pub fn story_state(&self, account_id: &str) -> Result<StoryState> {
        self.change(account_id, |tx, uid| load_story(tx, uid, now_ms()))
    }

    pub fn story_shops(&self, account_id: &str) -> Result<Vec<BackStoryLimitedShopInfo>> {
        self.change(account_id, |tx, uid| {
            let mut shops: Vec<_> = mode_tables().story_shops.iter().collect();
            shops.sort_by_key(|(id, _)| **id);
            shops.into_iter().map(|(id, shop)| shop_info(tx, uid, *id, &shop.limited)).collect()
        })
    }

    pub fn start_story(&self, account_id: &str, story: u16, id: u16, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let battle = battle(id)?;
            if battle.story != story {
                return Err(GameError::UnknownStoryBattle.into());
            }
            let faith = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| word(r, 0))?;
            if faith < battle.faith {
                return Err(GameError::StoryFaithTooLow.into());
            }
            let party = check_party(tx, uid, party, 1, &[])?;
            start_battle(tx, uid, BattleKind::BackStory, id.into(), 0, &party)
        })
    }

    /// Returns the best victory. A faster one in the collecting battle pays what the slower one collected and starts
    /// again. The first victory of all starts collecting by itself. The client does the same.
    pub fn end_story(&self, account_id: &str, key: i64, clear_round: u8) -> Result<StoryEnd> {
        self.change(account_id, |tx, uid| {
            let id = finish_battle(tx, uid, key, BattleKind::BackStory)?.id;
            let id = u16::try_from(id).map_err(|_| GameError::UnknownStoryBattle)?;
            battle(id)?;
            if clear_round == 0 {
                return Err(GameError::BattleNotWon.into());
            }
            let now = now_ms();
            let state = load_story(tx, uid, now)?;
            let best = state.round_of(id).map_or(clear_round, |old| old.min(clear_round));
            tx.execute(
                "INSERT INTO story_clears (uid, battle_id, clear_round) VALUES (?1, ?2, ?3)
                 ON CONFLICT(uid, battle_id) DO UPDATE SET clear_round = excluded.clear_round",
                params![uid, id, best],
            )?;
            let faster = state.battle == id && state.round_of(id).is_some_and(|old| best < old);
            let changes =
                if state.battle == 0 || faster { state.switch(tx, uid, id, now)? } else { Changes::default() };
            let best = BackSoryStageData { ex_battle_table_id: id, clear_round: best };
            Ok(StoryEnd { best, changes, at_ms: now })
        })
    }

    /// Collects the reward of another battle from now on and pays what the old one has collected.
    pub fn select_story(&self, account_id: &str, id: u16) -> Result<(BackSoryStageData, StoryPaid)> {
        self.change(account_id, |tx, uid| {
            battle(id)?;
            let now = now_ms();
            let state = load_story(tx, uid, now)?;
            let clear_round = state.round_of(id).ok_or(GameError::StoryNotCleared)?;
            if state.battle == id {
                return Err(GameError::StoryAlreadySelected.into());
            }
            let changes = state.switch(tx, uid, id, now)?;
            let state = StoryState { battle: id, since: now, ..state };
            Ok((BackSoryStageData { ex_battle_table_id: id, clear_round }, StoryPaid { changes, state }))
        })
    }

    pub fn collect_story(&self, account_id: &str) -> Result<StoryPaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let state = load_story(tx, uid, now)?;
            if state.battle == 0 {
                return Err(GameError::NoStorySelected.into());
            }
            if state.collected(now - state.since).is_none() {
                return Err(GameError::NoStoryReward.into());
            }
            let changes = state.switch(tx, uid, state.battle, now)?;
            Ok(StoryPaid { changes, state: StoryState { since: now, ..state } })
        })
    }

    /// Pays some hours at once. What waits stays as it is.
    pub fn boost_story(&self, account_id: &str) -> Result<StoryPaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let state = load_story(tx, uid, now)?;
            if state.battle == 0 {
                return Err(GameError::NoStorySelected.into());
            }
            let price = mode_tables().boost_price(state.boosts).ok_or(GameError::StoryBoostLimit)?;
            let reward = state.collected(mode_tables().values.boost_hours * HOUR_MS).ok_or(GameError::NoStoryReward)?;
            let paid = ledger::consume_crystals(tx, uid, price)?;
            let changes = ledger::grant(tx, uid, &[reward])?.after_paying(paid);
            let boosts = state.boosts + 1;
            let sql = "UPDATE accounts SET story_boost_day = ?1, story_boosts = ?2 WHERE uid = ?3";
            tx.execute(sql, params![day_number(now), boosts, uid])?;
            Ok(StoryPaid { changes, state: StoryState { boosts, ..state } })
        })
    }

    /// Sells by the id of the goods. The new counts come only for limited goods.
    pub fn buy_story(
        &self,
        account_id: &str,
        story: u16,
        limited: bool,
        item: u16,
        times: i32,
    ) -> Result<(Changes, Option<BackStoryLimitedShopInfo>)> {
        self.change(account_id, |tx, uid| {
            let shop = mode_tables().story_shops.get(&story).ok_or(GameError::UnknownStoryShop)?;
            let (offers, missing) = if limited {
                (&shop.limited, GameError::UnknownLimitedStoryItem)
            } else {
                (&shop.normal, GameError::UnknownStoryItem)
            };
            let offer = offers.iter().find(|o| o.id == item).ok_or(missing)?;
            if times < 1 {
                return Err(GameError::InvalidBuyCount.into());
            }
            if limited {
                let full = GameError::StoryItemLimit;
                Counter { kind: SHOP, id: goods_id(story, item), limit: offer.limit, full }.add(
                    tx,
                    uid,
                    times,
                    now_ms(),
                )?;
            }
            let changes = deliver(tx, uid, offer.good, &offer.price, times)?;
            let info = if limited { Some(shop_info(tx, uid, story, &shop.limited)?) } else { None };
            Ok((changes, info))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    const START: i64 = 1_798_076_574_000;

    fn fixture() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        CLOCK.set(Some(START));
        protagonist(&s);
        set(&s, "UPDATE accounts SET faith_lv = 60, cash = 0, cash_free = 1000");
        (dir, s)
    }

    fn win(s: &NormalizedStore, id: u16, round: u8) -> (u8, Changes) {
        let story = mode_tables().story_battles[&id].story;
        let key = s.start_story(ACC, story, id, &[protagonist(s)]).unwrap();
        let end = s.end_story(ACC, key, round).unwrap();
        (end.best.clear_round, end.changes)
    }

    #[test]
    fn a_special_operation_needs_faith_and_a_victory() {
        let (_dir, s) = fixture();
        let start = |story, id| s.start_story(ACC, story, id, &[protagonist(&s)]);
        set(&s, "UPDATE accounts SET faith_lv = 34");
        assert_eq!(refusal(start(1, 1)), GameError::StoryFaithTooLow);
        set(&s, "UPDATE accounts SET faith_lv = 60");
        assert_eq!(refusal(start(2, 1)), GameError::UnknownStoryBattle);
        // Not yet in 1.62.0 (story 7 shipped in 1.62.0).
        assert_eq!(refusal(start(8, 85)), GameError::UnknownStoryBattle);
        let key = start(1, 1).unwrap();
        assert_eq!(refusal(s.end_story(ACC, key, 0)), GameError::BattleNotWon);
        s.end_story(ACC, key, 9).unwrap();
        assert_eq!(refusal(s.end_story(ACC, key, 9)), GameError::UnknownBattle);
    }

    #[test]
    fn the_first_victory_starts_collecting_and_faster_ones_start_again() {
        let (_dir, s) = fixture();
        assert_eq!(refusal(s.collect_story(ACC)), GameError::NoStorySelected);
        assert_eq!(win(&s, 1, 5).0, 5);
        CLOCK.set(Some(START + 172_000 * 10));
        // Slower: nothing changes. Another battle: only its record.
        assert_eq!(win(&s, 1, 8).0, 5);
        assert!(win(&s, 2, 1).1.items.is_empty());
        let state = s.story_state(ACC).unwrap();
        assert_eq!((state.battle, state.since, state.clears.len()), (1, START, 2));
        let (best, paid) = win(&s, 1, 1);
        assert_eq!((best, paid.items[0].item_table_id, paid.items[0].changed_count), (1, 7001, 30));
        assert_eq!(s.story_state(ACC).unwrap().since, START + 1_720_000);
        assert_eq!(refusal(s.collect_story(ACC)), GameError::NoStoryReward);
        CLOCK.set(Some(START + 1_720_000 + 120_000));
        assert_eq!(s.collect_story(ACC).unwrap().changes.items[0].count, 33);
        assert_eq!(refusal(s.collect_story(ACC)), GameError::NoStoryReward);
    }

    #[test]
    fn collecting_stops_after_a_week_and_survives_the_clock() {
        let (_dir, s) = fixture();
        win(&s, 1, 1);
        CLOCK.set(Some(START - 5 * DAY_MS));
        assert_eq!(refusal(s.collect_story(ACC)), GameError::NoStoryReward);
        CLOCK.set(Some(START + 50 * DAY_MS));
        assert_eq!(s.collect_story(ACC).unwrap().changes.items[0].changed_count, 15_120);
        // Too slow for any reward.
        win(&s, 2, 40);
        s.select_story(ACC, 2).unwrap();
        CLOCK.set(Some(START + 90 * DAY_MS));
        assert_eq!(refusal(s.collect_story(ACC)), GameError::NoStoryReward);
        assert_eq!(refusal(s.boost_story(ACC)), GameError::NoStoryReward);
        assert_eq!(s.current_wealth(ACC).unwrap().cash_free, 1000);
    }

    #[test]
    fn choosing_another_reward_pays_the_old_one() {
        let (_dir, s) = fixture();
        win(&s, 1, 1);
        assert_eq!(refusal(s.select_story(ACC, 1)), GameError::StoryAlreadySelected);
        assert_eq!(refusal(s.select_story(ACC, 5)), GameError::StoryNotCleared);
        assert_eq!(refusal(s.select_story(ACC, 999)), GameError::UnknownStoryBattle);
        win(&s, 5, 2);
        CLOCK.set(Some(START + 240_000));
        let (stage, paid) = s.select_story(ACC, 5).unwrap();
        assert_eq!((stage.clear_round, paid.changes.items[0].changed_count, paid.state.battle), (2, 6, 5));
        let state = s.load_account_bundle(ACC).unwrap().story;
        assert_eq!((state.battle, state.since), (5, START + 240_000));
    }

    #[test]
    fn a_boost_pays_six_hours_and_keeps_the_rest() {
        let (_dir, s) = fixture();
        assert_eq!(refusal(s.boost_story(ACC)), GameError::NoStorySelected);
        win(&s, 1, 1);
        let prices: Vec<_> = (0..6)
            .map(|_| {
                let paid = s.boost_story(ACC).unwrap();
                assert_eq!((paid.changes.items[0].changed_count, paid.state.since), (540, START));
                -paid.changes.wealth.changed_cash_free
            })
            .collect();
        assert_eq!(prices, [15, 30, 30, 50, 50, 50]);
        assert_eq!(refusal(s.boost_story(ACC)), GameError::StoryBoostLimit);
        CLOCK.set(Some(START + DAY_MS));
        assert_eq!(s.story_state(ACC).unwrap().boosts, 0);
        set(&s, "UPDATE accounts SET cash_free = 14");
        assert_eq!(refusal(s.boost_story(ACC)), GameError::NotEnoughCash);
    }

    #[test]
    fn the_shop_takes_every_currency_and_ends_at_the_limit() {
        let (_dir, s) = fixture();
        let buy = |limited, item, times| s.buy_story(ACC, 1, limited, item, times);
        for id in [7001, 7002, 7003] {
            give(&s, id, 3000);
        }
        assert_eq!(refusal(buy(true, 1, 1)), GameError::NotEnoughItems);
        give(&s, 7004, 3000);
        let (sold, info) = buy(true, 1, 2).unwrap();
        assert_eq!((count_of(&s, 1010), count_of(&s, 7001), sold.items.len()), (54, 1600, 5));
        let info = info.unwrap();
        // The seventh limited line of this shop.
        assert_eq!((info.shop_table_id, info.buy_cnts.unwrap()[6]), (1, 2));
        assert_eq!(refusal(buy(true, 1, 2)), GameError::StoryItemLimit);
        assert_eq!(s.story_shops(ACC).unwrap()[0].buy_cnts.as_ref().unwrap()[6], 2);
        assert_eq!(refusal(buy(true, 9999, 1)), GameError::UnknownLimitedStoryItem);
        assert_eq!(refusal(buy(false, 9999, 1)), GameError::UnknownStoryItem);
        assert_eq!(refusal(buy(false, 5, 0)), GameError::InvalidBuyCount);
        assert_eq!(refusal(s.buy_story(ACC, 8, false, 5, 1)), GameError::UnknownStoryShop);
        let offer = mode_tables().story_shops[&1].normal.iter().find(|o| o.id == 5).unwrap();
        let prices: Vec<_> = offer.price.iter().map(|p| p.times(3).unwrap()).collect();
        let coins = || [7001, 7002, 7003, 7004].map(|id| count_of(&s, id));
        let before = coins();
        s.change(ACC, |tx, uid| ledger::grant(tx, uid, &prices)).unwrap();
        assert!(buy(false, 5, 3).unwrap().1.is_none(), "unlimited");
        assert_eq!(coins(), before);
    }
}
