//! Large changes with one click in the launcher. Each says in one line what it did, or nothing when the save is like
//! that already, so doing it twice does no harm. Nothing the player has gets less, except what `ClearMoney` says.
//!
//! What comes from mods stays as it is: the player changes that where the mods are.

use std::collections::{HashMap, HashSet};

use anyhow::{ensure, Result};
use rusqlite::{params, Transaction};
use serde::Deserialize;

use crate::catalog::catalog;
use crate::gacha_tables::gacha_tables;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::item_tables::{item_tables, Options};
use crate::reset_clock::day_number;
use crate::shop_tables::shop_tables;
use crate::stage_tables::{stage_tables, DAILY_STAGE, MAIN_STAGE};
use crate::storage::edit_ops::{add_guards, MAX_AMOUNT};
use crate::storage::gear_ops::load_gear;
use crate::storage::growth_edit::{complete_heroes, Completion};
use crate::storage::ledger::{self, Good};
use crate::storage::reward_ops::Gains;
use crate::storage::{byte, now_ms, tutorial_ops};
use crate::table::{GEAR_IDS, HERO_IDS, ITEM_IDS};

/// In the order in which they happen: the later ones find what the earlier ones brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quick {
    SkipTutorial,
    ClearStages,
    MaxFaith,
    AllGuards,
    MaxLevels,
    MaxGrowth,
    AllSkins,
    MaxGear,
    AllWeapons,
    AllStigmata,
    AllItems,
    AllLooks,
    MaxSpace,
    MaxMoney,
    ClearMoney,
    RefillDay,
    /// All of the above that give something.
    Everything,
}

const EVERYTHING: [Quick; 14] = [
    Quick::SkipTutorial,
    Quick::ClearStages,
    Quick::MaxFaith,
    Quick::AllGuards,
    Quick::MaxLevels,
    Quick::MaxGrowth,
    Quick::AllSkins,
    Quick::MaxGear,
    Quick::AllWeapons,
    Quick::AllStigmata,
    Quick::AllItems,
    Quick::AllLooks,
    Quick::MaxSpace,
    Quick::MaxMoney,
];

/// Every hero can wear several of the same accessory.
const ACCESSORIES: i64 = 99;
/// Critical damage helps every hero.
const FAVOURITE_STAT: u16 = 52;

impl Quick {
    /// The tutorial goes on when certain heroes join, so nobody may be there before their time.
    fn needs_tutorial(self) -> bool {
        matches!(self, Self::ClearStages | Self::AllGuards | Self::MaxLevels | Self::MaxGrowth | Self::AllSkins)
    }

    fn run(self, tx: &Transaction, uid: i64) -> Result<Option<String>> {
        match self {
            Self::SkipTutorial => skip_tutorial(tx, uid),
            Self::ClearStages => clear_stages(tx, uid),
            Self::MaxFaith => max_faith(tx, uid),
            Self::AllGuards => all_guards(tx, uid),
            Self::MaxLevels => max_levels(tx, uid),
            Self::MaxGrowth => heroes(tx, uid, Completion::Growth, "突破、职业、技能等全部拉满"),
            Self::AllSkins => heroes(tx, uid, Completion::Skins, "服装全部解锁"),
            Self::MaxGear => max_gear(tx, uid),
            Self::AllWeapons => all_weapons(tx, uid),
            Self::AllStigmata => all_stigmata(tx, uid),
            Self::AllItems => all_items(tx, uid),
            Self::AllLooks => all_looks(tx, uid),
            Self::MaxSpace => max_space(tx, uid),
            Self::MaxMoney => max_money(tx, uid),
            Self::ClearMoney => clear_money(tx, uid),
            Self::RefillDay => refill_day(tx, uid),
            Self::Everything => Ok(None),
        }
    }
}

pub(super) fn run(tx: &Transaction, uid: i64, wanted: &[Quick]) -> Result<Vec<String>> {
    let mut wanted = wanted.to_vec();
    if wanted.contains(&Quick::Everything) {
        wanted.extend(EVERYTHING);
    }
    wanted.sort_unstable();
    wanted.dedup();
    let mut lines = Vec::new();
    for quick in wanted {
        if quick.needs_tutorial() {
            require_tutorial(tx, uid)?;
        }
        lines.extend(quick.run(tx, uid)?);
    }
    Ok(lines)
}

fn tutorial_is_over(tx: &Transaction, uid: i64) -> Result<bool> {
    let step: u8 = tx.query_row("SELECT tutorial_step FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    Ok(step >= tutorial_ops::FINISHED)
}

pub(super) fn require_tutorial(tx: &Transaction, uid: i64) -> Result<()> {
    ensure!(tutorial_is_over(tx, uid)?, "这份存档还没打完新手教程。请先在游戏里打完，或者在“一键修改”里跳过");
    Ok(())
}

fn skip_tutorial(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    if tutorial_is_over(tx, uid)? {
        return Ok(None);
    }
    tutorial_ops::skip(tx, uid)?;
    Ok(Some("跳过新手教程：前 5 关算作通关，教程角色加入队伍".into()))
}

/// Main and sub stages with all goals, and the dungeons between them. Pays what the first victories would have paid:
/// heroes and chats of the story come from there.
fn clear_stages(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let tables = stage_tables();
    let done: HashMap<i32, u8> = tx
        .prepare("SELECT stage_id, goals FROM stage_clears WHERE uid = ?1")?
        .query_map([uid], |r| Ok((r.get(0)?, byte(r, 1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stages: Vec<_> = tables.stages.iter().filter(|(_, s)| s.kind != DAILY_STAGE).collect();
    stages.sort_unstable_by_key(|(id, _)| **id);
    let (mut main, mut sub, mut goals, mut dungeons) = (0, 0, 0, 0);
    let mut rewards = Vec::new();
    for (id, stage) in stages {
        let (before, all) = (done.get(id).copied().unwrap_or(0), stage.all_goals());
        if before & all == all {
            continue;
        }
        tx.execute(
            "INSERT INTO stage_clears (uid, stage_id, goals, clear_count) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(uid, stage_id) DO UPDATE SET goals = goals | excluded.goals, clear_count = MAX(clear_count, 1)",
            params![uid, id, all],
        )?;
        rewards.extend(stage.new_goal_rewards(before, all));
        if before & 1 == 1 {
            goals += 1;
            continue;
        }
        rewards.push(stage.clear_reward);
        *if stage.kind == MAIN_STAGE { &mut main } else { &mut sub } += 1;
    }
    let mut ids: Vec<_> = tables.dungeons.iter().collect();
    ids.sort_unstable_by_key(|(id, _)| **id);
    for (id, dungeon) in ids {
        let sql = "INSERT OR IGNORE INTO dungeon_clears (uid, dungeon_id) VALUES (?1, ?2)";
        if tx.execute(sql, params![uid, id])? > 0 {
            rewards.push(dungeon.reward);
            dungeons += 1;
        }
    }
    let counts = [(main, "个主线关卡"), (sub, "个支线关卡"), (dungeons, "个地下城"), (goals, "关补齐三星")];
    let counts: Vec<_> = counts.iter().filter(|c| c.0 > 0).map(|(n, what)| format!("{n} {what}")).collect();
    if counts.is_empty() {
        return Ok(None);
    }
    Gains::roll(rewards)?.pay(tx, uid, &[])?;
    Ok(Some(format!("通关：{}，首次奖励照发", counts.join("、"))))
}

fn max_faith(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let max = stage_tables().max_faith() as i64;
    let old: i64 = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    if old >= max {
        return Ok(None);
    }
    tx.execute("UPDATE accounts SET faith_lv = ?1, faith_exp = 0 WHERE uid = ?2", params![max, uid])?;
    Ok(Some(format!("信仰等级：{old} → {max}")))
}

fn all_guards(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let mut guards = gacha_tables().released_guards(now_ms());
    guards.retain(|id| !HERO_IDS.contains(id));
    add_guards(tx, uid, &guards)
}

/// The protagonist comes along, because nobody can pass that level.
fn max_levels(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let tables = growth_tables();
    let max = tables.values.max_hero_level;
    let mut low: Vec<(i64, i32, u8)> = tx
        .prepare("SELECT hero_idx, hero_table_id, lv FROM heroes WHERE uid = ?1 AND lv < ?2")?
        .query_map(params![uid, max], |r| Ok((r.get(0)?, r.get(1)?, byte(r, 2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    low.retain(|hero| !HERO_IDS.contains(&hero.1));
    for (idx, id, _) in &low {
        let exp = tables.hero(*id).map_or(0, |growth| tables.exp_for(growth, max));
        tx.execute("UPDATE heroes SET lv = ?1, exp = MAX(exp, ?2) WHERE hero_idx = ?3", params![max, exp, idx])?;
    }
    if low.is_empty() {
        return Ok(None);
    }
    let main = low
        .iter()
        .find(|h| h.1 == PROTAGONIST)
        .map(|h| format!("{} {} → {max}", catalog().hero_name(PROTAGONIST), h.2));
    let others = low.iter().filter(|h| h.1 != PROTAGONIST).count();
    let others = (others > 0).then(|| format!("{others} 名角色升到 {max} 级"));
    Ok(Some(format!("等级：{}", [main, others].into_iter().flatten().collect::<Vec<_>>().join("，"))))
}

/// Growth has needs in levels, so it brings them along.
fn heroes(tx: &Transaction, uid: i64, what: Completion, done: &str) -> Result<Option<String>> {
    let levels = if what == Completion::Growth { max_levels(tx, uid)? } else { None };
    let changed = complete_heroes(tx, uid, what)?;
    let line = (changed > 0).then(|| format!("{changed} 名角色的{done}"));
    let lines: Vec<_> = [levels, line].into_iter().flatten().collect();
    Ok((!lines.is_empty()).then(|| lines.join("；")))
}

/// What is in the bag or worn. The options of stigmata stay.
fn max_gear(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let mut raised = 0;
    for gear in load_gear(tx, uid, None)? {
        let id = gear.data.inheritance_table_id;
        let Some(row) = growth_tables().gear(id).filter(|_| !GEAR_IDS.contains(&id)) else { continue };
        let skill = growth_tables().max_skill_of_weapon(id);
        raised += tx.execute(
            "UPDATE inheritances SET lv = MAX(lv, ?1), skill_lv = MAX(skill_lv, ?2), exp = 0
             WHERE inheritance_idx = ?3 AND (lv < ?1 OR skill_lv < ?2)",
            params![row.max_lv, skill, gear.data.inheritance_idx],
        )?;
    }
    Ok((raised > 0).then(|| format!("{raised} 件武器和圣痕升到满级，武器突破到最高")))
}

/// Gives one of each, at the highest level.
fn give_gear(tx: &Transaction, uid: i64, goods: &[Good]) -> Result<()> {
    for gear in ledger::grant(tx, uid, goods)?.weapons {
        let max = growth_tables().gear(gear.inheritance_table_id).map_or(1, |row| row.max_lv);
        let sql = "UPDATE inheritances SET lv = ?1 WHERE inheritance_idx = ?2";
        tx.execute(sql, params![max, gear.inheritance_idx])?;
    }
    Ok(())
}

/// The weapons or the stigmata of the game itself.
fn game_gear(stigma: bool) -> impl Iterator<Item = i32> {
    catalog().gear.iter().filter(move |g| g.4 == stigma && !GEAR_IDS.contains(&g.0)).map(|g| g.0)
}

/// A weaker copy does not count.
fn all_weapons(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let best = |id| growth_tables().max_skill_of_weapon(id);
    let owned = load_gear(tx, uid, None)?;
    let full: HashSet<i32> = owned
        .iter()
        .map(|g| (g.data.inheritance_table_id, g.data.skill_lv.max(1)))
        .filter(|(id, lv)| *lv >= best(*id))
        .map(|(id, _)| id)
        .collect();
    let missing = game_gear(false).filter(|id| !full.contains(id));
    let goods: Vec<_> = missing.map(|id| Good::RaisedWeapon { id, count: 1, skill_lv: best(id) }).collect();
    give_gear(tx, uid, &goods)?;
    let max = growth_tables().values.max_weapon_skill;
    Ok((!goods.is_empty()).then(|| format!("新增 {} 种武器各一把，满级，能突破的都是 +{max}", goods.len())))
}

/// The favourite stat as often as possible, each at its highest value.
fn best_options(id: i32) -> Options {
    let (count, choices) = item_tables().option_choices(id);
    let best = choices.iter().find(|c| c.0 == FAVOURITE_STAT).or(choices.first()).map_or((0, 0), |c| (c.0, c.2));
    std::array::from_fn(|i| if i < count { best } else { (0, 0) })
}

fn all_stigmata(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let owned: HashSet<i32> = load_gear(tx, uid, None)?.iter().map(|g| g.data.inheritance_table_id).collect();
    let missing = game_gear(true).filter(|id| !owned.contains(id));
    let good = |id| match best_options(id) {
        // The lowest grade has no options.
        [(0, _), ..] => Good::Weapon { id, count: 1 },
        options => Good::ChosenStigma { id, count: 1, options },
    };
    let goods: Vec<_> = missing.map(good).collect();
    give_gear(tx, uid, &goods)?;
    Ok((!goods.is_empty()).then(|| format!("新增 {} 种圣痕各一件，满级，副属性是暴击伤害", goods.len())))
}

/// As many of each item as the game stacks. Boxes that open by themselves cannot lie in the bag, and what only unlocks
/// a costume or a background is of no use there.
fn all_items(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let (items, growth) = (item_tables(), growth_tables());
    let mut raised = 0;
    for item in catalog().items.iter().filter(|item| !ITEM_IDS.contains(&item.0)) {
        let (id, most) = (item.0, item.8);
        let unlocks = items.lobby_of(id).is_some() || !growth.skins_of(id).is_empty();
        if unlocks || items.item_box(id).is_some_and(|b| b.instant) {
            continue;
        }
        raised += tx.execute(
            "INSERT INTO items (uid, item_table_id, count) VALUES (?1, ?2, ?3)
             ON CONFLICT(uid, item_table_id) DO UPDATE SET count = excluded.count WHERE count < excluded.count",
            params![uid, id, most],
        )?;
    }
    Ok((raised > 0).then(|| format!("{raised} 种道具补到 9999 个，每种只能有一个的补到 1 个")))
}

fn all_looks(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let (mut lobbies, mut accessories) = (0, 0);
    for id in &shop_tables().lobbies {
        lobbies += tx.execute("INSERT OR IGNORE INTO lobbies (uid, lobby_id) VALUES (?1, ?2)", params![uid, id])?;
    }
    for id in &shop_tables().accessories {
        accessories += tx.execute(
            "INSERT INTO accessories (uid, table_id, count) VALUES (?1, ?2, ?3)
             ON CONFLICT(uid, table_id) DO UPDATE SET count = excluded.count WHERE count < excluded.count",
            params![uid, id, ACCESSORIES],
        )?;
    }
    let lobbies = (lobbies > 0).then(|| format!("解锁 {lobbies} 个圣所"));
    let accessories = (accessories > 0).then(|| format!("{accessories} 种饰品补到 {ACCESSORIES} 个"));
    let lines: Vec<_> = [lobbies, accessories].into_iter().flatten().collect();
    Ok((!lines.is_empty()).then(|| lines.join("，")))
}

fn max_space(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let values = &growth_tables().values;
    let changed = tx.execute(
        "UPDATE accounts SET gear_expand = MAX(gear_expand, ?1), hero_expand = MAX(hero_expand, ?2)
         WHERE uid = ?3 AND (gear_expand < ?1 OR hero_expand < ?2)",
        params![values.gear_expand_max, values.hero_expand_max, uid],
    )?;
    Ok((changed > 0).then(|| "装备背包和护卫名额扩充到最大".into()))
}

fn max_money(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let points = growth_tables().values.trait_point_max;
    let mut lines = Vec::new();
    for (column, name, most) in [
        ("gold", "光辉币", MAX_AMOUNT),
        ("cash_free", "星辉结晶", MAX_AMOUNT),
        ("trait_point", "魂泉水位", points.into()),
    ] {
        let sql = format!("UPDATE accounts SET {column} = ?1 WHERE uid = ?2 AND {column} < ?1");
        if tx.execute(&sql, params![most, uid])? > 0 {
            lines.push(format!("{name} → {most}"));
        }
    }
    Ok((!lines.is_empty()).then(|| lines.join("，")))
}

/// Paid crystals as well: the game shows both kinds as one.
fn clear_money(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let sql = "SELECT gold, cash + cash_free FROM accounts WHERE uid = ?1";
    let (gold, crystals): (i64, i64) = tx.query_row(sql, [uid], |r| Ok((r.get(0)?, r.get(1)?)))?;
    tx.execute("UPDATE accounts SET gold = 0, cash = 0, cash_free = 0 WHERE uid = ?1", [uid])?;
    let lines = [("光辉币", gold), ("星辉结晶", crystals)].into_iter().filter(|m| m.1 != 0);
    let lines: Vec<_> = lines.map(|(name, old)| format!("{name}：{old} → 0")).collect();
    Ok((!lines.is_empty()).then(|| lines.join("，")))
}

/// Tickets, daily stages and the quick collections, as a new day would do. What was collected stays collected.
fn refill_day(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let today = day_number(now_ms());
    let mut changed = 0;
    for (kind, full) in &stage_tables().tickets {
        changed += tx.execute(
            "UPDATE tickets SET count = MAX(count, ?1), bought = 0
             WHERE uid = ?2 AND kind = ?3 AND day = ?4 AND (count < ?1 OR bought > 0)",
            params![full, uid, kind, today],
        )?;
    }
    for sql in [
        "UPDATE daily_stages SET done = 0 WHERE uid = ?1 AND day = ?2 AND done <> 0",
        "UPDATE accounts SET boosts = 0 WHERE uid = ?1 AND boost_day = ?2 AND boosts > 0",
        "UPDATE accounts SET story_boosts = 0 WHERE uid = ?1 AND story_boost_day = ?2 AND story_boosts > 0",
    ] {
        changed += tx.execute(sql, params![uid, today])?;
    }
    Ok((changed > 0).then(|| "今天的门票、每日关卡和快速领取次数恢复到没用过的样子".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::edit_ops::SaveEdit;
    use crate::storage::test_support::*;
    use crate::storage::NormalizedStore;

    const ALL: [Quick; 16] = {
        let mut all = [Quick::ClearMoney; 16];
        let mut i = 0;
        while i < EVERYTHING.len() {
            all[i] = EVERYTHING[i];
            i += 1;
        }
        all[15] = Quick::RefillDay;
        all
    };

    fn quick(s: &NormalizedStore, quick: Quick) -> Result<Vec<String>> {
        Ok(s.edit(ACC, &SaveEdit { quick: vec![quick], ..Default::default() })?.0)
    }

    #[test]
    fn everything_fills_a_new_save_and_does_nothing_the_second_time() {
        let (_dir, s) = store();
        s.current_wealth(ACC).unwrap();
        let said = s.preview_edit(ACC, &SaveEdit { quick: vec![Quick::Everything], ..Default::default() }).unwrap();
        assert_eq!(quick(&s, Quick::Everything).unwrap(), said);
        assert!(said.len() >= 12, "{said:#?}");
        assert!(quick(&s, Quick::Everything).unwrap_err().to_string().contains("没有需要修改"));
        for one in EVERYTHING {
            assert!(quick(&s, one).is_err(), "{one:?} is part of everything");
        }

        let roster = s.roster(ACC).unwrap();
        assert!(roster.missing.is_empty() && roster.god_roads.iter().all(|r| r.1 == r.2));
        for h in &roster.heroes {
            assert_eq!((h.lv, h.rarity, h.friendship), (60, h.max_rarity, h.max_friendship), "{}", h.name);
            assert!(h.steps.iter().all(|k| k.chosen.is_some()) && h.learnable.is_empty(), "{}", h.name);
            assert!(h.skills.iter().all(|k| k.lv == k.max) && h.skins.iter().all(|k| k.owned), "{}", h.name);
            assert!(h.demigod.is_some() || h.demigod_skills.is_empty(), "{}", h.name);
            assert!(h.own_weapon.as_ref().is_none_or(|w| w.skill_lv == 5) && h.weapon_skin_slot != Some(false));
        }
        assert!(roster.gear.iter().all(|g| g.lv == g.max_lv && (g.skill_lv == 5 || g.skill_lv == 0)));
        let have: HashSet<i32> = roster.gear.iter().map(|g| g.id).collect();
        assert!(catalog().gear.iter().all(|g| have.contains(&g.0)));
        assert!(s.load_account_bundle(ACC).unwrap().items.iter().filter(|i| i.count == 9999).count() > 600);
        let info = crate::storage::backup::read_info(s.db_path(), ACC).unwrap().unwrap();
        for (now, all) in [info.faith_progress, info.hero_progress, info.main_progress, info.side_progress] {
            assert_eq!(now, all);
        }
    }

    #[test]
    fn nobody_joins_before_the_tutorial_is_over_and_the_rest_works() {
        let (_dir, s) = store();
        s.current_wealth(ACC).unwrap();
        for one in ALL {
            let done = quick(&s, one);
            if one.needs_tutorial() {
                assert!(done.unwrap_err().to_string().contains("新手教程"), "{one:?}");
                set(&s, "UPDATE accounts SET tutorial_step = 0");
            } else if one == Quick::SkipTutorial {
                done.unwrap();
                set(&s, "UPDATE accounts SET tutorial_step = 0");
            } else if let Err(e) = done {
                assert!(e.to_string().contains("没有需要修改"), "{one:?}: {e:#}");
            }
        }
    }

    #[test]
    fn what_the_player_has_never_gets_less() {
        let (_dir, s) = store();
        set_up(&s);
        give(&s, 66, 20_000);
        set(&s, "UPDATE accounts SET gold = 5000000000, faith_lv = 60, faith_exp = 7");
        quick(&s, Quick::Everything).unwrap();
        let now = s.load_account_bundle(ACC).unwrap();
        assert!(count_of(&s, 66) >= 20_000 && now.account.gold >= 5_000_000_000);
        assert_eq!(now.account.cash_free as i64, MAX_AMOUNT);
    }

    fn set_up(s: &NormalizedStore) {
        protagonist(s);
        quick(s, Quick::SkipTutorial).unwrap();
    }

    #[test]
    fn a_choice_of_the_player_stays() {
        let (_dir, s) = store();
        set_up(&s);
        let two = hero(&s, 2, 60, 5);
        quick(&s, Quick::MaxGrowth).unwrap();
        let view = |idx| s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == idx).unwrap();
        let options = |h: &crate::storage::growth_edit::HeroView| h.steps.iter().map(|k| k.choices.len()).max();
        let taken = view(two);
        assert!(options(&taken).is_some());
        let worn = taken.skin;
        quick(&s, Quick::AllSkins).unwrap();
        assert_eq!(view(two).skin, worn, "the hero keeps the clothes");
        let god = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.demigod.is_some());
        if let Some(god) = god {
            let other = god.demigod_skills.last().unwrap().id;
            let sql =
                format!("UPDATE heroes SET demigod_skill = {other}, demigod_skill_lv = 1 WHERE hero_idx = {}", god.idx);
            set(&s, &sql);
            quick(&s, Quick::MaxGrowth).unwrap();
            assert_eq!(view(god.idx).demigod, Some((other, 5)));
        }
    }

    #[test]
    fn mercenaries_grow_as_well() {
        let (_dir, s) = store();
        set_up(&s);
        let idx = hero(&s, 501, 1, 1);
        quick(&s, Quick::MaxGrowth).unwrap();
        let h = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == idx).unwrap();
        assert!(h.mercenary && h.lv == 60 && h.rarity == h.max_rarity && h.steps.iter().all(|k| k.chosen.is_some()));
    }

    #[test]
    fn stages_pay_their_first_rewards_once_and_bring_chats() {
        let (_dir, s) = store();
        set_up(&s);
        let before = s.load_account_bundle(ACC).unwrap();
        let line = quick(&s, Quick::ClearStages).unwrap().remove(0);
        assert!(line.contains("主线关卡") && line.contains("地下城"), "{line}");
        let after = s.load_account_bundle(ACC).unwrap();
        assert!(after.account.gold > before.account.gold && after.account.cash_free > before.account.cash_free);
        assert!(after.heroes.len() > before.heroes.len() && !s.load_app_chattings(ACC).unwrap().is_empty());
        assert!(quick(&s, Quick::ClearStages).is_err());
        set(&s, "UPDATE stage_clears SET goals = 1 WHERE stage_id = 7");
        assert_eq!(quick(&s, Quick::ClearStages).unwrap(), ["通关：1 关补齐三星，首次奖励照发"]);
    }

    #[test]
    fn money_goes_and_the_day_starts_again() {
        let (_dir, s) = store();
        set_up(&s);
        assert!(quick(&s, Quick::RefillDay).is_err(), "nothing was used");
        s.buy_ticket(ACC, 2).unwrap();
        let first = s.load_account_bundle(ACC).unwrap().stages.daily[0].stage_event_table_id;
        let key = s.start_daily_stage(ACC, first, 0, &[protagonist(&s)]).unwrap();
        s.end_daily_stage(ACC, key, &stage_tables().stages[&first].goal).unwrap();
        quick(&s, Quick::RefillDay).unwrap();
        let day = s.load_account_bundle(ACC).unwrap().stages;
        assert!(day.daily[0].is_complete == 0 && day.tickets[0].count == 3 && day.boss_tickets_bought == 0);
        assert_eq!(day.tickets[1].count, 4, "a bought ticket stays");
        quick(&s, Quick::ClearMoney).unwrap();
        let account = s.load_account_bundle(ACC).unwrap().account;
        assert_eq!((account.gold, account.cash, account.cash_free), (0, 0, 0));
        assert!(quick(&s, Quick::ClearMoney).is_err());
    }
}
