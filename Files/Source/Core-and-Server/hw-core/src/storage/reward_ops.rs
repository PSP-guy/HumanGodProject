//! Pays the rewards of battles: money, items, heroes, experience, faith, chats and posts.

use anyhow::Result;
use rusqlite::{params, Transaction};

use crate::dto::{
    ChangedUserFaithData, EventRewardData, HeroData, HeroLevelUpData, InheritanceData, TakeHeroData,
    TakeInheritanceData,
};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::random;
use crate::stage_tables::stage_tables;
use crate::storage::chat_ops::{unlock_boards, unlock_chats};
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::load_hero;
use crate::storage::ledger::{self, Good};
use crate::storage::{byte, now_ms, word};

fn boxed<T>(rows: impl IntoIterator<Item = T>) -> Option<Vec<Option<Box<T>>>> {
    Some(rows.into_iter().map(|r| Some(Box::new(r))).collect())
}

/// Everything one battle pays, with the dice already rolled.
#[derive(Debug, Default)]
pub(super) struct Gains {
    goods: Vec<Good>,
    exp: i32,
    player_exp: i32,
    faith: i32,
    chats: Vec<u16>,
    boards: Vec<u16>,
}

impl Gains {
    /// Adds up rows of the reward table; 0 stands for no reward.
    pub fn roll(ids: impl IntoIterator<Item = i32>) -> Result<Self> {
        let mut gains = Self::default();
        for id in ids.into_iter().filter(|id| *id != 0) {
            let reward = stage_tables().reward(id).ok_or_else(|| anyhow::anyhow!("reward {id} is missing"))?;
            gains.add_goods(reward.gold, &[]);
            gains.goods.extend((reward.gem > 0).then_some(Good::CashFree(reward.gem)));
            gains.goods.extend(reward.heroes.iter().map(|id| Good::Hero { id: *id, count: 1 }));
            let hit = |chance: u32| random::below(10_000) < u64::from(chance);
            gains.goods.extend(reward.items.iter().filter(|i| hit(i.2)).map(|i| Good::Item { id: i.0, count: i.1 }));
            gains
                .goods
                .extend(reward.weapons.iter().filter(|w| hit(w.2)).map(|w| Good::Weapon { id: w.0, count: w.1 }));
            gains.exp += reward.exp;
            gains.player_exp += reward.player_exp;
            gains.faith += reward.faith;
            gains.chats.extend(&reward.chats);
            gains.boards.extend(&reward.boards);
        }
        Ok(gains)
    }

    pub fn add_goods(&mut self, gold: i64, items: &[(i32, i32)]) {
        self.goods.extend((gold > 0).then_some(Good::Gold(gold)));
        self.goods.extend(items.iter().map(|&(id, count)| Good::Item { id, count }));
    }

    /// Pays everything or nothing. `party` gets the experience.
    pub fn pay(self, tx: &Transaction, uid: i64, party: &[i64]) -> Result<EventRewardData> {
        let changes = ledger::grant(tx, uid, &self.goods)?;
        let levels = if self.exp + self.player_exp > 0 {
            add_experience(tx, uid, party, self.exp, self.player_exp)?
        } else {
            Vec::new()
        };
        let now = now_ms();
        Ok(EventRewardData {
            result_wealth: Some(Box::new(changes.wealth)),
            changed_user_faith_data: Some(Box::new(add_faith(tx, uid, self.faith)?)),
            changed_item_datas: boxed(changes.items),
            hero_level_up_datas: boxed(levels),
            take_inheritance_datas: boxed(changes.weapons.into_iter().map(taken)),
            take_hero_datas: boxed(changes.heroes.into_iter().map(|hero| TakeHeroData {
                hero_table_id: hero.hero_table_id,
                add_hero_datas: boxed([hero]),
                count: 1,
                ..Default::default()
            })),
            app_chatting_latest_update_time: now,
            app_board_latest_update_time: now,
            add_app_chatting_datas: boxed(unlock_chats(tx, uid, &self.chats)?),
            add_app_board_datas: boxed(unlock_boards(tx, uid, &self.boards)?),
        })
    }
}

pub fn taken(gear: InheritanceData) -> TakeInheritanceData {
    TakeInheritanceData {
        inheritance_idx: gear.inheritance_idx,
        inheritance_table_id: gear.inheritance_table_id,
        skill_lv: gear.skill_lv,
        random_option_id1: gear.random_option_id1,
        random_option_value1: gear.random_option_value1,
        random_option_id2: gear.random_option_id2,
        random_option_value2: gear.random_option_value2,
        random_option_id3: gear.random_option_id3,
        random_option_value3: gear.random_option_value3,
        is_lock: gear.is_lock,
    }
}

fn add_faith(tx: &Transaction, uid: i64, add_exp: i32) -> Result<ChangedUserFaithData> {
    let sql = "SELECT faith_lv, faith_exp FROM accounts WHERE uid = ?1";
    let (lv, exp) = tx.query_row(sql, [uid], |r| Ok((word(r, 0)?, r.get(1)?)))?;
    let (faith_lv, faith_exp) = stage_tables().raise_faith(lv, exp, add_exp);
    super::write_one(
        tx,
        "UPDATE accounts SET faith_lv = ?1, faith_exp = ?2 WHERE uid = ?3",
        params![faith_lv, faith_exp, uid],
    )?;
    Ok(ChangedUserFaithData { faith_lv, faith_exp, add_exp })
}

/// Experience and friendship, as the client takes them over after a reward.
pub(super) fn level_data(hero: HeroData) -> HeroLevelUpData {
    HeroLevelUpData {
        hero_idx: hero.hero_idx,
        lv: hero.lv,
        exp: hero.exp,
        friendship_lv: hero.friendship_lv,
        friendship_score: hero.friendship_score,
        hero_capability_data: hero.hero_capability_data,
    }
}

/// The protagonist first: the others cannot pass the level of the protagonist.
pub(super) fn add_experience(
    tx: &Transaction,
    uid: i64,
    party: &[i64],
    exp: i32,
    player_exp: i32,
) -> Result<Vec<HeroLevelUpData>> {
    let tables = growth_tables();
    let sql = "SELECT hero_idx FROM heroes WHERE uid = ?1 AND hero_table_id = ?2";
    let main: i64 = tx.query_row(sql, params![uid, PROTAGONIST], |r| r.get(0))?;
    let mut party = party.to_vec();
    party.sort_by_key(|idx| *idx != main);
    let mut changed = Vec::new();
    for idx in party {
        let hero = load_hero(tx, uid, idx)?;
        let growth = tables.hero(hero.hero_table_id).ok_or(GameError::UnknownHeroId)?;
        let (add, limit) = if idx == main {
            (player_exp, tables.values.max_hero_level)
        } else {
            let leader = tx.query_row("SELECT lv FROM heroes WHERE hero_idx = ?1", [main], |r| byte(r, 0))?;
            (exp, leader.min(tables.values.max_hero_level))
        };
        // A level from an older save may come without its experience.
        let start = hero.exp.max(tables.exp_for(growth, hero.lv));
        let total = start.saturating_add(add).min(tables.exp_for(growth, limit)).max(start);
        let lv = tables.level_at(growth, total).max(hero.lv);
        super::write_one(tx, "UPDATE heroes SET lv = ?1, exp = ?2 WHERE hero_idx = ?3", params![lv, total, idx])?;
        if idx != main {
            count(tx, uid, Deed::RaiseHero, (lv - hero.lv).into())?;
        }
        changed.push(level_data(load_hero(tx, uid, idx)?));
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn exp(s: &crate::storage::NormalizedStore, party: &[i64], exp: i32, player: i32) -> Vec<(i64, u8, i32)> {
        let gains = Gains { exp, player_exp: player, ..Default::default() };
        let paid = s.change(ACC, |tx, uid| gains.pay(tx, uid, party)).unwrap();
        paid.hero_level_up_datas.into_iter().flatten().flatten().map(|h| (h.hero_idx, h.lv, h.exp)).collect()
    }

    #[test]
    fn heroes_follow_the_level_of_the_protagonist() {
        let (_dir, s) = store();
        let (main, two) = (protagonist(&s), hero(&s, 2, 1, 3));
        // 200 for level 2; hero 2 needs six times as much.
        assert_eq!(exp(&s, &[two, main], 1200, 199), [(main, 1, 199), (two, 1, 0)]);
        assert_eq!(exp(&s, &[two, main], 1200, 1), [(main, 2, 200), (two, 2, 1200)]);
        assert_eq!(exp(&s, &[two], i32::MAX, 0), [(two, 2, 1200)]);
        assert_eq!(exp(&s, &[main], 0, i32::MAX)[0].1, 60);
        let full = saved_hero(&s, main).exp;
        assert_eq!(exp(&s, &[main], 0, 500), [(main, 60, full)]);
    }

    #[test]
    fn an_old_level_without_experience_never_falls() {
        let (_dir, s) = store();
        let two = hero(&s, 2, 30, 3);
        let main = protagonist(&s);
        let start = growth_tables().exp_for(growth_tables().hero(2).unwrap(), 30);
        assert_eq!(exp(&s, &[two, main], 100, 100), [(main, 30, 158_100), (two, 30, start)]);
        // Above the protagonist, for example after an import.
        set(&s, "UPDATE heroes SET lv = 40 WHERE hero_table_id = 2");
        assert_eq!(exp(&s, &[two], 100, 0)[0].1, 40);
    }

    #[test]
    fn one_battle_pays_every_kind_of_reward_once() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        // The first victory in stage 42 brings hero 45, a chat and a post.
        let ids = || stage_tables().stages[&42].new_goal_rewards(0, 1).to_vec();
        let pay = || s.change(ACC, |tx, uid| Gains::roll(ids())?.pay(tx, uid, &[main])).unwrap();
        let count = |data: &EventRewardData| {
            let hero = data.take_hero_datas.as_ref().unwrap().len();
            (
                hero,
                data.add_app_chatting_datas.as_ref().unwrap().len(),
                data.add_app_board_datas.as_ref().unwrap().len(),
            )
        };
        let first = pay();
        assert_eq!(count(&first), (1, 1, 1));
        assert_eq!(first.add_app_chatting_datas.unwrap()[0].as_ref().unwrap().chatting_state, 0);
        assert_eq!(count(&pay()), (0, 0, 0), "another copy becomes material");
        assert!(s.load_account_bundle(ACC).unwrap().heroes.iter().any(|h| h.hero_table_id == 45));
    }

    #[test]
    fn a_full_bag_refuses_the_whole_reward() {
        let (_dir, s) = store();
        give(&s, 66, i32::MAX);
        let gold = s.current_wealth(ACC).unwrap().gold;
        let paid = s.change(ACC, |tx, uid| Gains::roll([10])?.pay(tx, uid, &[]));
        assert_eq!(refusal(paid), GameError::TooManyItems);
        assert_eq!(s.current_wealth(ACC).unwrap().gold, gold);
    }
}
