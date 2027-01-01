//! Large changes with one click in the launcher. Each says in one line what it did, or nothing when the save is like
//! that already, so doing it twice does no harm (except `AddAccessories`, which stacks +3 up to its cap). Nothing the
//! player has gets less, except what `ClearMoney` and reset actions explicitly say.
//!
//! What comes from mods stays as it is: the player changes that where the mods are.

use std::collections::{HashMap, HashSet};

use anyhow::{ensure, Result};
use rusqlite::{params, Transaction};
use serde::Deserialize;

use crate::catalog::catalog;
use crate::gacha_tables::gacha_tables;
use crate::growth_tables::growth_tables;
use crate::reset_clock::{day_number, week_number};
use crate::shop_tables::shop_tables;
use crate::stage_tables::{stage_tables, BOSS_TICKET, DAILY_STAGE, MAIN_STAGE, WISH_TICKET};
use crate::storage::chat_ops::{finish_friendships, Finished};
use crate::storage::edit_ops::{add_guards, MAX_AMOUNT};
use crate::storage::gear_ops::load_gear;
use crate::storage::growth_edit::{complete_heroes, unlock_demigods, Completion};
use crate::storage::ledger::{self, Good};
use crate::storage::reward_ops::Gains;
use crate::storage::{byte, now_ms, tutorial_ops, word};
use crate::table::{GEAR_IDS, HERO_IDS};

/// Guards excluded from `AllFemaleGuards`:
/// 6 = Canisk (卡尼斯克), 26 = Gulsni (古尔斯尼), 34 = Gulam (古拉姆).
/// Verified against 1.62.0 `Hero.json` and `catalog.json`.
const EXCLUDED_MALE_GUARDS: [i32; 3] = [6, 26, 34];

/// Each click of `AddAccessories` adds 3 copies per accessory, clamped at 999 (exact multiple of 3).
pub const ACCESSORY_STEP: i64 = 3;
pub const ACCESSORY_CAP: i64 = 999;

/// In the order in which they happen: the later ones find what the earlier ones brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quick {
    SkipTutorial,
    ClearStages,
    MaxFaith,
    AllGuards,
    AllFemaleGuards,
    MaxOwnedSkills,
    UnlockDemigods,
    AllSkins,
    MaxFriendship,
    AllWeapons,
    AllLobbies,
    AddAccessories,
    MaxSpace,
    MaxMoney,
    ClearMoney,
    ResetWish,
    ResetBoss,
    ResetCrack,
}

impl Quick {
    /// The tutorial goes on when certain heroes join, so nobody may be there before their time.
    fn needs_tutorial(self) -> bool {
        matches!(
            self,
            Self::ClearStages
                | Self::AllGuards
                | Self::AllFemaleGuards
                | Self::MaxOwnedSkills
                | Self::UnlockDemigods
                | Self::AllSkins
                | Self::MaxFriendship
        )
    }

    fn run(self, tx: &Transaction, uid: i64) -> Result<Option<String>> {
        match self {
            Self::SkipTutorial => skip_tutorial(tx, uid),
            Self::ClearStages => clear_stages(tx, uid),
            Self::MaxFaith => max_faith(tx, uid),
            Self::AllGuards => all_guards(tx, uid),
            Self::AllFemaleGuards => all_female_guards(tx, uid),
            Self::MaxOwnedSkills => max_owned_skills(tx, uid),
            Self::UnlockDemigods => unlock_all_demigods(tx, uid),
            Self::AllSkins => all_skins(tx, uid),
            Self::MaxFriendship => max_friendship(tx, uid),
            Self::AllWeapons => all_weapons(tx, uid),
            Self::AllLobbies => all_lobbies(tx, uid),
            Self::AddAccessories => add_accessories(tx, uid),
            Self::MaxSpace => max_space(tx, uid),
            Self::MaxMoney => max_money(tx, uid),
            Self::ClearMoney => clear_money(tx, uid),
            Self::ResetWish => reset_wish(tx, uid),
            Self::ResetBoss => reset_boss(tx, uid),
            Self::ResetCrack => reset_crack(tx, uid),
        }
    }
}

pub(super) fn run(tx: &Transaction, uid: i64, wanted: &[Quick]) -> Result<Vec<String>> {
    let mut wanted = wanted.to_vec();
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

fn all_female_guards(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let mut guards = gacha_tables().released_guards(now_ms());
    guards.retain(|id| !HERO_IDS.contains(id) && !EXCLUDED_MALE_GUARDS.contains(id));
    add_guards(tx, uid, &guards)
}

fn max_owned_skills(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let changed = complete_heroes(tx, uid, Completion::Skills)?;
    Ok((changed > 0).then(|| format!("{changed} 名已拥有角色的技能已升至满级")))
}

fn unlock_all_demigods(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let (unlocked, raised_rarity) = unlock_demigods(tx, uid)?;
    if unlocked == 0 {
        return Ok(None);
    }
    let msg = if raised_rarity > 0 {
        format!("为 {unlocked} 名角色解锁半神化（默认「西风的神威」Lv.5），其中 {raised_rarity} 名同步提升至 EX 品级")
    } else {
        format!("为 {unlocked} 名角色解锁半神化（默认「西风的神威」Lv.5）")
    };
    Ok(Some(msg))
}

fn all_skins(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let changed = complete_heroes(tx, uid, Completion::Skins)?;
    Ok((changed > 0).then(|| format!("{changed} 名已拥有角色的服装已全部解锁")))
}

/// Heroes of mods as well: their friendship has chats and events like any other.
fn max_friendship(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let Finished { heroes, chats, boards, events } = finish_friendships(tx, uid)?;
    let counts = [
        (heroes, "名角色好感度升至满级"),
        (chats, "段轻语聊标记为已完成"),
        (boards, "条轻语Plus 标记为已完成"),
        (events, "个好感事件的首次奖励照发"),
    ];
    let counts: Vec<_> = counts.iter().filter(|c| c.0 > 0).map(|(n, what)| format!("{n} {what}")).collect();
    Ok((!counts.is_empty()).then(|| counts.join("，")))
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

fn all_lobbies(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let mut lobbies = 0usize;
    for id in &shop_tables().lobbies {
        lobbies += tx.execute("INSERT OR IGNORE INTO lobbies (uid, lobby_id) VALUES (?1, ?2)", params![uid, id])?;
    }
    Ok((lobbies > 0).then(|| format!("解锁 {lobbies} 个圣所")))
}

fn add_accessories(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let mut updated = 0usize;
    for id in &shop_tables().accessories {
        updated += tx.execute(
            "INSERT INTO accessories (uid, table_id, count) VALUES (?1, ?2, ?3)
             ON CONFLICT(uid, table_id) DO UPDATE SET count = MIN(count + ?3, ?4) WHERE count < ?4",
            params![uid, id, ACCESSORY_STEP, ACCESSORY_CAP],
        )?;
    }
    Ok((updated > 0).then(|| format!("{updated} 种饰品各增加 {ACCESSORY_STEP} 件（单种上限 {ACCESSORY_CAP} 件）")))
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

/// Restores today's Wish entry tickets and clears today's daily Wish stage completions.
fn reset_wish(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let today = day_number(now_ms());
    let mut changed = 0;
    if let Some(&full) = stage_tables().tickets.get(&WISH_TICKET) {
        changed += tx.execute(
            "UPDATE tickets SET count = MAX(count, ?1), bought = 0
             WHERE uid = ?2 AND kind = ?3 AND day = ?4 AND (count < ?1 OR bought > 0)",
            params![full, uid, WISH_TICKET, today],
        )?;
    }
    changed += tx.execute(
        "UPDATE daily_stages SET done = 0 WHERE uid = ?1 AND day = ?2 AND done <> 0",
        params![uid, today],
    )?;
    Ok((changed > 0).then(|| "今日愿望入场券与愿望关卡状态已重置".into()))
}

/// Restores today's Bounty (Boss) entry tickets and resets today's crystal purchase count while keeping extra tickets.
fn reset_boss(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let today = day_number(now_ms());
    let Some(&full) = stage_tables().tickets.get(&BOSS_TICKET) else {
        return Ok(None);
    };
    let changed = tx.execute(
        "UPDATE tickets SET count = MAX(count, ?1), bought = 0
         WHERE uid = ?2 AND kind = ?3 AND day = ?4 AND (count < ?1 OR bought > 0)",
        params![full, uid, BOSS_TICKET, today],
    )?;
    Ok((changed > 0).then(|| "今日讨伐入场券与购买次数已重置".into()))
}

/// Resets this week's Rift (Crack) reward progress for normal rifts (preserving highest floor) and resets deep rifts.
fn reset_crack(tx: &Transaction, uid: i64) -> Result<Option<String>> {
    let this_week = week_number(now_ms());
    let rows: Vec<(u16, u16, u16, u16)> = tx
        .prepare("SELECT region, best, paid, limit_paid FROM crack_progress WHERE uid = ?1 AND week = ?2")?
        .query_map(params![uid, this_week], |r| Ok((word(r, 0)?, word(r, 1)?, word(r, 2)?, word(r, 3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (mut normal, mut deep) = (0usize, 0usize);
    for (region, best, paid, limit_paid) in rows {
        if stage_tables().is_deep(region) {
            if best > 0 || paid > 0 || limit_paid > 0 {
                tx.execute("DELETE FROM crack_progress WHERE uid = ?1 AND region = ?2", params![uid, region])?;
                deep += 1;
            }
        } else if paid > 0 || limit_paid > 0 {
            tx.execute(
                "UPDATE crack_progress SET paid = 0, limit_paid = 0 WHERE uid = ?1 AND region = ?2",
                params![uid, region],
            )?;
            normal += 1;
        }
    }
    let mut parts = Vec::new();
    if normal > 0 {
        parts.push(format!("{normal} 个普通裂缝的本周奖励进度已重置（保留历史最高层数）"));
    }
    if deep > 0 {
        parts.push(format!("{deep} 个深层裂缝的本周层数与奖励进度已清空"));
    }
    Ok((!parts.is_empty()).then(|| parts.join("，")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_tables::PROTAGONIST;
    use crate::storage::edit_ops::SaveEdit;
    use crate::storage::growth_edit::{DEFAULT_DEMIGOD_LEVEL, DEFAULT_DEMIGOD_SKILL};
    use crate::storage::growth_ops::DEMIGOD_RARITY;
    use crate::storage::test_support::*;
    use crate::storage::NormalizedStore;

    const ALL: [Quick; 18] = [
        Quick::SkipTutorial,
        Quick::ClearStages,
        Quick::MaxFaith,
        Quick::AllGuards,
        Quick::AllFemaleGuards,
        Quick::MaxOwnedSkills,
        Quick::UnlockDemigods,
        Quick::AllSkins,
        Quick::MaxFriendship,
        Quick::AllWeapons,
        Quick::AllLobbies,
        Quick::AddAccessories,
        Quick::MaxSpace,
        Quick::MaxMoney,
        Quick::ClearMoney,
        Quick::ResetWish,
        Quick::ResetBoss,
        Quick::ResetCrack,
    ];

    fn quick(s: &NormalizedStore, quick: Quick) -> Result<Vec<String>> {
        Ok(s.edit(ACC, &SaveEdit { quick: vec![quick], ..Default::default() })?.0)
    }

    fn set_up(s: &NormalizedStore) {
        protagonist(s);
        quick(s, Quick::SkipTutorial).unwrap();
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
    fn all_female_guards_excludes_only_gulam_canisk_and_gulsni() {
        let (_dir, s) = store();
        set_up(&s);
        quick(&s, Quick::AllFemaleGuards).unwrap();
        let owned: HashSet<i32> = s.roster(ACC).unwrap().heroes.into_iter().map(|h| h.id).collect();
        for excluded in EXCLUDED_MALE_GUARDS {
            assert!(!owned.contains(&excluded), "hero {excluded} should be excluded");
        }
        // Other guards (including 7 Yeon Chaeyoung, 9 Kilon, 11 Platina, 31 Hongpamang) stay included.
        for included in [7, 9, 11, 31] {
            assert!(owned.contains(&included), "hero {included} should be included");
        }
        assert!(quick(&s, Quick::AllFemaleGuards).unwrap_err().to_string().contains("没有需要修改"));
        // AllGuards can still recruit the excluded male guards from the pool afterwards.
        let added = quick(&s, Quick::AllGuards).unwrap();
        assert!(!added.is_empty());
        let owned_after: HashSet<i32> = s.roster(ACC).unwrap().heroes.into_iter().map(|h| h.id).collect();
        assert!(owned_after.contains(&6) && owned_after.contains(&26));
    }

    #[test]
    fn max_owned_skills_raises_skills_without_touching_levels_or_classes() {
        let (_dir, s) = store();
        set_up(&s);
        let two = hero(&s, 2, 7, 2);
        let before = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == two).unwrap();
        quick(&s, Quick::MaxOwnedSkills).unwrap();
        let roster = s.roster(ACC).unwrap();
        let after = roster.heroes.iter().find(|h| h.idx == two).unwrap();
        assert_eq!((after.lv, after.rarity, after.friendship), (before.lv, before.rarity, before.friendship));
        assert_eq!(after.classes, before.classes);
        assert!(after.skills.iter().all(|sk| sk.lv == sk.max));
        let main = roster.heroes.iter().find(|h| h.id == PROTAGONIST).unwrap();
        assert!(main.learnable.is_empty() && main.skills.iter().all(|sk| sk.lv == sk.max));
        assert!(roster.god_roads.iter().all(|r| r.1 == 0), "god roads stay untouched");
        assert!(quick(&s, Quick::MaxOwnedSkills).unwrap_err().to_string().contains("没有需要修改"));
    }

    #[test]
    fn unlock_demigods_raises_to_ex_defaults_to_west_wind_and_keeps_existing() {
        let (_dir, s) = store();
        set_up(&s);
        // Hero 19 (Lois) and hero 16 (Pantri) support demigod; hero 19 starts below EX.
        let low = hero(&s, 19, 10, 2);
        let preset = hero(&s, 16, 10, 6);
        let alt_skill = s
            .roster(ACC)
            .unwrap()
            .heroes
            .into_iter()
            .find(|h| h.idx == preset)
            .unwrap()
            .demigod_skills
            .into_iter()
            .find(|sk| sk.id != DEFAULT_DEMIGOD_SKILL)
            .unwrap()
            .id;
        set(
            &s,
            &format!(
                "UPDATE heroes SET demigod_group = 1, demigod_skill = {alt_skill}, demigod_skill_lv = 2 WHERE hero_idx = {preset}"
            ),
        );
        // Hero 2 (Min Eunsol) does not support demigod.
        let plain = hero(&s, 2, 10, 2);

        let lines = quick(&s, Quick::UnlockDemigods).unwrap();
        assert!(lines[0].contains("西风的神威") && lines[0].contains("EX"), "{lines:?}");
        let view = |idx| s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == idx).unwrap();
        let low_after = view(low);
        assert_eq!(low_after.rarity, DEMIGOD_RARITY);
        assert_eq!(low_after.demigod, Some((DEFAULT_DEMIGOD_SKILL, DEFAULT_DEMIGOD_LEVEL)));
        let preset_after = view(preset);
        assert_eq!(preset_after.rarity, 6, "existing rarity above EX stays");
        assert_eq!(preset_after.demigod, Some((alt_skill, 2)), "existing dominion stays");
        let plain_after = view(plain);
        assert_eq!((plain_after.rarity, plain_after.demigod), (2, None));
        assert!(quick(&s, Quick::UnlockDemigods).unwrap_err().to_string().contains("没有需要修改"));
    }

    #[test]
    fn lobbies_and_accessories_work_independently_and_accessories_cap_at_999() {
        let (_dir, s) = store();
        set_up(&s);
        let lobby_line = quick(&s, Quick::AllLobbies).unwrap();
        assert!(lobby_line[0].contains("圣所"), "{lobby_line:?}");
        assert!(s.accessories(ACC).unwrap().is_empty(), "lobbies must not touch accessories");
        assert!(quick(&s, Quick::AllLobbies).unwrap_err().to_string().contains("没有需要修改"));

        quick(&s, Quick::AddAccessories).unwrap();
        let accs = s.accessories(ACC).unwrap();
        assert_eq!(accs.len(), shop_tables().accessories.len());
        assert!(accs.iter().all(|a| a.count == 3));

        quick(&s, Quick::AddAccessories).unwrap();
        assert!(s.accessories(ACC).unwrap().iter().all(|a| a.count == 6));

        set(&s, &format!("UPDATE accessories SET count = {}", ACCESSORY_CAP - 2));
        quick(&s, Quick::AddAccessories).unwrap();
        assert!(s.accessories(ACC).unwrap().iter().all(|a| a.count == ACCESSORY_CAP as i32));
        assert!(quick(&s, Quick::AddAccessories).unwrap_err().to_string().contains("没有需要修改"));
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
    fn wish_boss_and_crack_resets_are_independent_and_idempotent() {
        let (_dir, s) = store();
        set_up(&s);
        assert!(quick(&s, Quick::ResetWish).is_err());
        assert!(quick(&s, Quick::ResetBoss).is_err());
        assert!(quick(&s, Quick::ResetCrack).is_err());

        // Use a wish attempt and buy a boss ticket.
        let main = protagonist(&s);
        s.buy_ticket(ACC, BOSS_TICKET).unwrap();
        let first = s.load_account_bundle(ACC).unwrap().stages.daily[0].stage_event_table_id;
        let key = s.start_daily_stage(ACC, first, 0, &[main]).unwrap();
        s.end_daily_stage(ACC, key, &stage_tables().stages[&first].goal).unwrap();

        // ResetWish resets only wish ticket and daily stage, leaving boss bought count untouched.
        quick(&s, Quick::ResetWish).unwrap();
        let day = s.load_account_bundle(ACC).unwrap().stages;
        assert_eq!(day.daily[0].is_complete, 0);
        assert_eq!(day.tickets.iter().find(|t| t.contents_ticket_type == WISH_TICKET).unwrap().count, 3);
        assert_eq!(day.boss_tickets_bought, 1);
        assert!(quick(&s, Quick::ResetWish).is_err());

        // ResetBoss resets bought count and preserves extra tickets.
        quick(&s, Quick::ResetBoss).unwrap();
        let day = s.load_account_bundle(ACC).unwrap().stages;
        assert_eq!(day.boss_tickets_bought, 0);
        assert_eq!(day.tickets.iter().find(|t| t.contents_ticket_type == BOSS_TICKET).unwrap().count, 4);
        assert!(quick(&s, Quick::ResetBoss).is_err());

        // Clear normal crack (region 1) and current deep crack, then ResetCrack.
        set(&s, "UPDATE accounts SET faith_lv = 60");
        let k1 = s.start_crack(ACC, 1, 1, &[main]).unwrap();
        s.end_crack(ACC, k1, 3, 2).unwrap();
        let deep_region = stage_tables().deep_crack(now_ms()).0;
        let k2 = s.start_crack(ACC, deep_region, 1, &[main]).unwrap();
        s.end_crack(ACC, k2, 2, 1).unwrap();

        let crack_lines = quick(&s, Quick::ResetCrack).unwrap();
        assert!(crack_lines[0].contains("普通裂缝") && crack_lines[0].contains("深层裂缝"), "{crack_lines:?}");
        let bundle = s.load_account_bundle(ACC).unwrap().stages;
        let normal = bundle.cracks.iter().find(|c| c.crack_region_table_id == 1).unwrap();
        assert_eq!((normal.achievement_number, normal.reward_number, normal.limit_reward_number), (3, 0, 0));
        assert!(bundle.cracks.iter().all(|c| c.crack_region_table_id != deep_region));
        assert!(quick(&s, Quick::ResetCrack).is_err());
    }

    #[test]
    fn money_and_skins_and_weapons_and_space_work() {
        let (_dir, s) = store();
        set_up(&s);
        let two = hero(&s, 2, 10, 2);
        let worn = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == two).unwrap().skin;
        quick(&s, Quick::AllSkins).unwrap();
        let after = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == two).unwrap();
        assert_eq!(after.skin, worn);
        assert!(after.skins.iter().all(|sk| sk.owned));
        quick(&s, Quick::AllWeapons).unwrap();
        assert!(quick(&s, Quick::AllWeapons).is_err());
        quick(&s, Quick::MaxSpace).unwrap();
        assert!(quick(&s, Quick::MaxSpace).is_err());
        quick(&s, Quick::MaxMoney).unwrap();
        quick(&s, Quick::ClearMoney).unwrap();
        let account = s.load_account_bundle(ACC).unwrap().account;
        assert_eq!((account.gold, account.cash, account.cash_free), (0, 0, 0));
        assert!(quick(&s, Quick::ClearMoney).is_err());
    }
}
