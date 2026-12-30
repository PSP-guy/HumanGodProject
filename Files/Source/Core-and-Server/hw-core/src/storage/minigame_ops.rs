//! Mini games: best scores, coins with a weekly limit, goals with a reward, and the shops for the coins.

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::{ChangedItemData, MiniGameClearRewardData, MiniGamePlayData, MiniGameShopData, MiniGameShopSlotData};
use crate::game_error::GameError;
use crate::mode_tables::{mode_tables, MiniGame, MiniGameOffer};
use crate::reset_clock::{week_number, Reset};
use crate::shop_tables::signed_count;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::shop_ops::{counts, deliver, Counter};
use crate::storage::{byte, now_ms, NormalizedStore};

/// Purchases are counted under this name.
pub(super) const SHOP: &str = "mini_game";
/// States of a reward in the client.
const READY: u8 = 1;
const PAID: u8 = 2;
/// Place of the reward for all goals of a game.
const ALL: u8 = 0;

/// Coins earned in this week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Coins {
    /// The game whose event is running, 0 for none.
    pub event_game: u8,
    pub event: i32,
    pub regular: i32,
}

#[derive(Debug, Clone, Default)]
pub struct MiniGameState {
    pub coins: Coins,
    pub shops: Vec<MiniGameShopData>,
}

/// What a round brought.
#[derive(Debug)]
pub struct MiniGameEnd {
    pub best: i32,
    pub coins: Coins,
    pub items: Vec<ChangedItemData>,
    pub goals: MiniGameClearRewardData,
}

fn goods_id(shop: u8, slot: u8) -> i32 {
    i32::from(shop) * 100 + i32::from(slot)
}

/// How often purchases of these goods start over.
pub(super) fn reset_of(goods: i32) -> Option<Reset> {
    let shop = u8::try_from(goods / 100).ok()?;
    let offers = mode_tables().mini_game_shops.get(&shop)?;
    offers.iter().find(|o| i32::from(o.slot) == goods % 100).map(|o| o.reset)
}

fn load_coins(conn: &Connection, uid: i64, now: i64) -> Result<Coins> {
    let running = mode_tables().event_game(now).map_or(0, |g| g.id);
    let sql = "SELECT coin_week, event_game, event_coins, regular_coins FROM accounts WHERE uid = ?1";
    let (week, game, event, regular): (i64, u8, i32, i32) =
        conn.query_row(sql, [uid], |r| Ok((r.get(0)?, byte(r, 1)?, r.get(2)?, r.get(3)?)))?;
    let this_week = week == week_number(now);
    Ok(Coins {
        event_game: running,
        event: if this_week && game == running { event } else { 0 },
        regular: if this_week { regular } else { 0 },
    })
}

pub(super) fn load_mini_games(conn: &Connection, uid: i64, now: i64) -> Result<MiniGameState> {
    let bought = counts(conn, uid, SHOP, now)?;
    let slots = |shop: u8, offers: &[MiniGameOffer]| {
        let slot = |o: &MiniGameOffer| MiniGameShopSlotData {
            slot_idx: o.slot as i8,
            buy_cnt: signed_count(bought.get(&goods_id(shop, o.slot)).copied().unwrap_or(0)),
        };
        Some(offers.iter().map(|o| Some(Box::new(slot(o)))).collect())
    };
    let mut ids: Vec<u8> = mode_tables().mini_game_shops.keys().copied().collect();
    ids.sort();
    let open = ids.into_iter().filter_map(|id| Some((id, mode_tables().open_game_shop(id, now)?)));
    let shops =
        open.map(|(id, offers)| MiniGameShopData { shop_table_id: id, shop_slot_datas: slots(id, offers) }).collect();
    Ok(MiniGameState { coins: load_coins(conn, uid, now)?, shops })
}

fn load_goals(conn: &Connection, uid: i64, game: &MiniGame) -> Result<MiniGameClearRewardData> {
    let mut data = MiniGameClearRewardData { mini_game_table_id: game.id, ..Default::default() };
    let mut stmt = conn.prepare("SELECT slot, paid FROM mini_game_clears WHERE uid = ?1 AND game_id = ?2")?;
    let rows = stmt.query_map(params![uid, game.id], |r| Ok((byte(r, 0)?, r.get::<_, bool>(1)?)))?;
    for row in rows {
        let (slot, paid) = row?;
        let state = if paid { PAID } else { READY };
        match slot {
            ALL => data.is_receive_all_clear_reward = paid.into(),
            1 => data.clear_reward_slot1 = state,
            2 => data.clear_reward_slot2 = state,
            3 => data.clear_reward_slot3 = state,
            4 => data.clear_reward_slot4 = state,
            5 => data.clear_reward_slot5 = state,
            6 => data.clear_reward_slot6 = state,
            7 => data.clear_reward_slot7 = state,
            8 => data.clear_reward_slot8 = state,
            9 => data.clear_reward_slot9 = state,
            10 => data.clear_reward_slot10 = state,
            _ => {}
        }
    }
    Ok(data)
}

fn find(id: u8) -> Result<&'static MiniGame, GameError> {
    mode_tables().mini_game(id).ok_or(GameError::UnknownMiniGame)
}

/// Pays the coins of a round as far as the week allows.
fn pay_coins(tx: &Transaction, uid: i64, game: &MiniGame, score: i32, now: i64) -> Result<(Coins, Changes)> {
    let mut coins = load_coins(tx, uid, now)?;
    let (coin, limit) = game.coin(now);
    let earned = if game.is_event(now) { &mut coins.event } else { &mut coins.regular };
    let count = game.coins_for(score).min(limit - *earned).max(0);
    *earned += count;
    tx.execute(
        "UPDATE accounts SET coin_week = ?1, event_game = ?2, event_coins = ?3, regular_coins = ?4 WHERE uid = ?5",
        params![week_number(now), coins.event_game, coins.event, coins.regular, uid],
    )?;
    let good = (count > 0).then_some(Good::Item { id: coin, count });
    Ok((coins, ledger::grant(tx, uid, good.as_slice())?))
}

impl NormalizedStore {
    /// Best scores and the goals of every game that has some.
    pub fn mini_games(&self, account_id: &str) -> Result<(Vec<MiniGamePlayData>, Vec<MiniGameClearRewardData>)> {
        self.change(account_id, |tx, uid| {
            let mut stmt =
                tx.prepare("SELECT game_id, best_score FROM mini_game_scores WHERE uid = ?1 ORDER BY game_id")?;
            let scores =
                stmt.query_map([uid], |r| Ok(MiniGamePlayData { mini_game_table_id: byte(r, 0)?, score: r.get(1)? }))?;
            let mut scores: Vec<_> = scores.collect::<rusqlite::Result<_>>()?;
            scores.retain(|s| mode_tables().mini_game(s.mini_game_table_id).is_some());
            let games = mode_tables().mini_games.iter().filter(|g| !g.clears.is_empty());
            Ok((scores, games.map(|g| load_goals(tx, uid, g)).collect::<Result<_>>()?))
        })
    }

    /// `log` tells which goal was reached: the hero, the cleared chapters and a third value.
    pub fn end_mini_game(&self, account_id: &str, id: u8, score: i32, log: [i32; 3]) -> Result<MiniGameEnd> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let game = find(id)?;
            if !game.has_started(now) {
                return Err(GameError::MiniGameNotStarted.into());
            }
            let score = score.max(0);
            let best = tx.query_row(
                "INSERT INTO mini_game_scores (uid, game_id, best_score) VALUES (?1, ?2, ?3)
                 ON CONFLICT(uid, game_id) DO UPDATE SET best_score = MAX(best_score, excluded.best_score)
                 RETURNING best_score",
                params![uid, id, score],
                |r| r.get(0),
            )?;
            for (slot, _) in (1u8..).zip(&game.clears).filter(|(_, goal)| goal.is_reached(log)) {
                let sql = "INSERT OR IGNORE INTO mini_game_clears (uid, game_id, slot) VALUES (?1, ?2, ?3)";
                tx.execute(sql, params![uid, id, slot])?;
            }
            let (coins, changes) = pay_coins(tx, uid, game, score, now)?;
            Ok(MiniGameEnd { best, coins, items: changes.items, goals: load_goals(tx, uid, game)? })
        })
    }

    /// Slots count from 1. `all` asks for the reward for all goals, which needs every other one to be collected.
    pub fn claim_mini_game(
        &self,
        account_id: &str,
        id: u8,
        slot: u8,
        all: bool,
    ) -> Result<(MiniGameClearRewardData, Changes)> {
        self.change(account_id, |tx, uid| {
            let game = find(id)?;
            let good = if all {
                let sql = "SELECT COUNT(*) FROM mini_game_clears WHERE uid = ?1 AND game_id = ?2 AND paid = 1
                           AND slot BETWEEN 1 AND ?3";
                let goals = game.clears.len() as i64;
                let paid: i64 = tx.query_row(sql, params![uid, id, goals], |r| r.get(0))?;
                if paid < goals {
                    return Err(GameError::WrongMiniGameReward.into());
                }
                let sql = "INSERT OR IGNORE INTO mini_game_clears (uid, game_id, slot) VALUES (?1, ?2, ?3)";
                tx.execute(sql, params![uid, id, ALL])?;
                game.all_clear
            } else {
                usize::from(slot).checked_sub(1).and_then(|i| game.clears.get(i)).map(|c| c.good)
            };
            let good = good.and_then(|g| g.times(1)).ok_or(GameError::WrongMiniGameReward)?;
            let sql = "UPDATE mini_game_clears SET paid = 1 WHERE uid = ?1 AND game_id = ?2 AND slot = ?3 AND paid = 0";
            if tx.execute(sql, params![uid, id, if all { ALL } else { slot }])? == 0 {
                return Err(GameError::WrongMiniGameReward.into());
            }
            let changes = ledger::grant(tx, uid, &[good])?;
            Ok((load_goals(tx, uid, game)?, changes))
        })
    }

    /// Returns the new number of purchases.
    pub fn buy_mini_game(&self, account_id: &str, shop: u8, slot: u8, times: i32) -> Result<(Changes, i32)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            if !mode_tables().mini_game_shops.contains_key(&shop) {
                return Err(GameError::UnknownMiniGameShop.into());
            }
            let offers = mode_tables().open_game_shop(shop, now).ok_or(GameError::MiniGameShopClosed)?;
            let offer = offers.iter().find(|o| o.slot == slot).ok_or(GameError::UnknownMiniGameOffer)?;
            let counter =
                Counter { kind: SHOP, id: goods_id(shop, slot), limit: offer.limit, full: GameError::ShopLimitReached };
            let bought = counter.add(tx, uid, times, now)?;
            Ok((deliver(tx, uid, offer.good, &[offer.price], times)?, bought))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    /// 2026-11-20 (Friday), while the event of game 2 runs.
    const EVENT: i64 = 1_795_132_800_000;
    const FRUIT: u8 = 1;
    const SURVIVOR: u8 = 2;

    fn fixture() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        CLOCK.set(Some(EVENT));
        protagonist(&s);
        (dir, s)
    }

    #[test]
    fn a_week_brings_a_limited_number_of_coins() {
        let (_dir, s) = fixture();
        let play = |game, score| s.end_mini_game(ACC, game, score, [0; 3]).unwrap();
        let first = play(SURVIVOR, 2600);
        assert_eq!((first.best, first.items[0].item_table_id, first.items[0].count), (2600, 6503, 400));
        let second = play(SURVIVOR, 9000);
        assert_eq!((second.best, second.items[0].changed_count), (9000, 100), "only up to the limit");
        let third = play(SURVIVOR, 10);
        assert_eq!((third.best, third.items.len()), (9000, 0));
        // The other game pays the regular coin with a limit of its own.
        let fruit = play(FRUIT, -5);
        assert_eq!((fruit.best, fruit.items[0].item_table_id, fruit.items[0].count), (0, 6501, 100));
        assert_eq!(fruit.coins, Coins { event_game: 2, event: 500, regular: 100 });
        assert_eq!(s.load_account_bundle(ACC).unwrap().mini_games.coins, fruit.coins);
        CLOCK.set(Some(EVENT + 7 * DAY_MS));
        assert_eq!(play(SURVIVOR, 10).items[0].changed_count, 100);
    }

    #[test]
    fn a_game_goes_on_after_its_event() {
        let (_dir, s) = fixture();
        s.end_mini_game(ACC, SURVIVOR, 10, [0; 3]).unwrap();
        CLOCK.set(Some(EVENT + 100 * DAY_MS));
        let end = s.end_mini_game(ACC, SURVIVOR, 10, [0; 3]).unwrap();
        assert_eq!((end.items[0].item_table_id, end.coins.event_game, end.coins.event), (6501, 0, 0));
        CLOCK.set(Some(EVENT - 100 * DAY_MS));
        assert_eq!(refusal(s.end_mini_game(ACC, SURVIVOR, 10, [0; 3])), GameError::MiniGameNotStarted);
        assert_eq!(refusal(s.end_mini_game(ACC, 9, 10, [0; 3])), GameError::UnknownMiniGame);
    }

    #[test]
    fn every_hero_who_ends_the_story_opens_an_accessory() {
        let (_dir, s) = fixture();
        let play = |hero, chapters| s.end_mini_game(ACC, SURVIVOR, 1, [hero, chapters, 0]).unwrap().goals;
        let claim = |slot, all| s.claim_mini_game(ACC, SURVIVOR, slot, all);
        assert_eq!(play(1, 7).clear_reward_slot1, 0);
        assert_eq!(refusal(claim(1, false)), GameError::WrongMiniGameReward);
        assert_eq!(play(1, 8).clear_reward_slot1, 1);
        let (data, got) = claim(1, false).unwrap();
        assert_eq!((data.clear_reward_slot1, got.accessories.len()), (2, 1));
        assert_eq!(refusal(claim(1, false)), GameError::WrongMiniGameReward);
        assert_eq!(play(1, 8).clear_reward_slot1, 2, "playing again does not open it again");
        for hero in 2..=6 {
            assert_eq!(refusal(claim(0, true)), GameError::WrongMiniGameReward);
            play(hero, 8);
            claim(hero as u8, false).unwrap();
        }
        assert_eq!([0, 7, 255].map(|slot| refusal(claim(slot, false))), [GameError::WrongMiniGameReward; 3]);
        assert_eq!(claim(0, true).unwrap().0.is_receive_all_clear_reward, 1);
        assert_eq!(refusal(claim(0, true)), GameError::WrongMiniGameReward);
        assert_eq!(refusal(s.claim_mini_game(ACC, FRUIT, 0, true)), GameError::WrongMiniGameReward);
        let (scores, goals) = s.mini_games(ACC).unwrap();
        assert_eq!((scores.len(), goals.len(), goals[0].is_receive_all_clear_reward), (1, 1, 1));
    }

    #[test]
    fn shops_open_with_their_event_and_count_by_period() {
        let (_dir, s) = fixture();
        for coin in [6501, 6502, 6503] {
            give(&s, coin, 10_000);
        }
        let buy = |shop, slot, times| s.buy_mini_game(ACC, shop, slot, times);
        assert_eq!(refusal(buy(2, 1, 1)), GameError::MiniGameShopClosed);
        assert_eq!(refusal(buy(9, 1, 1)), GameError::UnknownMiniGameShop);
        assert_eq!(refusal(buy(3, 9, 1)), GameError::UnknownMiniGameOffer);
        assert_eq!(refusal(buy(3, 1, 0)), GameError::InvalidBuyCount);
        let (sold, bought) = buy(3, 1, 15).unwrap();
        assert_eq!((sold.items.len(), bought, count_of(&s, 6503)), (2, 15, 9250));
        assert_eq!(refusal(buy(3, 1, 1)), GameError::ShopLimitReached);
        // Weekly gold, monthly item and an unlimited one in the regular shop.
        assert_eq!(buy(1, 4, 2).unwrap().0.wealth.changed_gold, 100_000);
        buy(1, 1, 1).unwrap();
        assert_eq!(buy(1, 5, 50).unwrap().1, 50);
        let bought = || {
            let shops = s.load_account_bundle(ACC).unwrap().mini_games.shops;
            let count =
                |i: usize, slot: usize| shops[i].shop_slot_datas.as_ref().unwrap()[slot].as_ref().unwrap().buy_cnt;
            (shops.len(), count(0, 0), count(0, 3), count(1, 0))
        };
        assert_eq!(bought(), (2, 1, 2, 15));
        CLOCK.set(Some(EVENT + 7 * DAY_MS));
        assert_eq!(bought(), (2, 1, 0, 15), "weekly");
        CLOCK.set(Some(EVENT + 14 * DAY_MS));
        assert_eq!(bought(), (2, 0, 0, 15), "monthly");
        CLOCK.set(Some(EVENT + 100 * DAY_MS));
        assert_eq!(s.load_account_bundle(ACC).unwrap().mini_games.shops.len(), 1);
        give(&s, 5026, i32::MAX - count_of(&s, 5026));
        assert_eq!(refusal(buy(1, 5, 1)), GameError::TooManyItems);
    }
}
