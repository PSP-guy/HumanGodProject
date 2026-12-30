//! Cracks: floors that are played one after another. Every floor pays once a week, and once more for a fast victory.
//! The deep crack changes its region every week and starts over.

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{ChangedItemData, CrackFloorData, CrackFloorNumberRewardInfo, DeepCrackExploreData, ResultWealthData};
use crate::game_error::GameError;
use crate::reset_clock::week_number;
use crate::stage_tables::stage_tables;
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::goals::{count, Deed};
use crate::storage::reward_ops::Gains;
use crate::storage::{now_ms, word, NormalizedStore};

#[derive(Debug)]
pub struct CrackEnd {
    pub wealth: Option<Box<ResultWealthData>>,
    pub items: Option<Vec<Option<Box<ChangedItemData>>>>,
    pub progress: CrackFloorData,
    /// Floors that were paid now, from and to.
    pub paid: CrackFloorNumberRewardInfo,
    pub limit_paid: CrackFloorNumberRewardInfo,
    /// The week changed during the battle.
    pub new_week: bool,
}

pub(super) fn deep_crack(now: i64) -> DeepCrackExploreData {
    let (deep_crack_use_crack_floor_id, deep_crack_explore_weekly_buff_id) = stage_tables().deep_crack(now);
    DeepCrackExploreData { deep_crack_use_crack_floor_id, deep_crack_explore_weekly_buff_id }
}

fn progress(tx: &Transaction, uid: i64, region: u16, week: i64) -> Result<CrackFloorData> {
    let sql = "SELECT best, paid, limit_paid, week FROM crack_progress WHERE uid = ?1 AND region = ?2";
    let saved = tx.query_row(sql, params![uid, region], |r| Ok((word(r, 0)?, word(r, 1)?, word(r, 2)?, r.get(3)?)));
    let saved: Option<(u16, u16, u16, i64)> = saved.optional()?;
    let (achievement_number, reward_number, limit_reward_number) = match saved {
        Some((best, paid, limit_paid, saved_week)) if saved_week == week => (best, paid, limit_paid),
        Some((best, ..)) if !stage_tables().is_deep(region) => (best, 0, 0),
        _ => (0, 0, 0),
    };
    Ok(CrackFloorData { crack_region_table_id: region, achievement_number, reward_number, limit_reward_number })
}

pub(super) fn load_progress(tx: &Transaction, uid: i64, now: i64) -> Result<Vec<CrackFloorData>> {
    let mut regions = tx.prepare("SELECT region FROM crack_progress WHERE uid = ?1 ORDER BY 1")?;
    let regions = regions.query_map([uid], |r| word(r, 0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rows = Vec::new();
    for region in regions.into_iter().filter(|r| stage_tables().crack(*r).is_some()) {
        rows.push(progress(tx, uid, region, week_number(now))?);
    }
    Ok(rows)
}

/// The floors after `paid` up to `reached`.
fn due(paid: u16, reached: u16) -> CrackFloorNumberRewardInfo {
    if reached <= paid {
        return CrackFloorNumberRewardInfo::default();
    }
    CrackFloorNumberRewardInfo { start_crack_floor_number: paid + 1, end_crack_floor_number: reached }
}

impl NormalizedStore {
    pub fn start_crack(&self, account_id: &str, region: u16, floor: u16, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let (now, tables) = (now_ms(), stage_tables());
            if tables.crack(region).is_none() || (tables.is_deep(region) && tables.deep_crack(now).0 != region) {
                return Err(GameError::WrongCrackRegion.into());
            }
            let needed = tables.crack_faith(region, floor).ok_or(GameError::WrongCrackFloor)?;
            if floor > progress(tx, uid, region, week_number(now))?.achievement_number + 1 {
                return Err(GameError::WrongCrackFloor.into());
            }
            let faith = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| word(r, 0))?;
            if faith < needed {
                return Err(GameError::CrackNeedsFaith.into());
            }
            let party = check_party(tx, uid, party, 1, &[])?;
            start_battle(tx, uid, BattleKind::Crack, region.into(), floor.into(), &party)
        })
    }

    /// `reached` is the last cleared floor and `limit_reached` the last one cleared fast enough; 0 = none.
    /// Everything counts for the week in which the battle started.
    pub fn end_crack(&self, account_id: &str, key: i64, reached: u16, limit_reached: u16) -> Result<CrackEnd> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::Crack)?;
            let (region, week) = (battle.id as u16, week_number(battle.started_at_ms));
            let floors = stage_tables().crack(region).ok_or(GameError::WrongCrackRegion)?;
            // Less than the first floor of the battle means that none was cleared.
            let cleared =
                |floor: u16| if i32::from(floor) < battle.detail { 0 } else { floor.min(floors.len() as u16) };
            let (reached, limit_reached) = (cleared(reached), cleared(limit_reached).min(cleared(reached)));
            if reached > 0 {
                count(tx, uid, Deed::ExploreCrack, 1)?;
                if stage_tables().is_deep(region) {
                    count(tx, uid, Deed::ExploreDeepCrack, 1)?;
                }
            }
            let before = progress(tx, uid, region, week)?;
            let paid = due(before.reward_number, reached);
            let limit_paid = due(before.limit_reward_number, limit_reached);

            let mut gains = Gains::default();
            let numbered = || (1u16..).zip(floors);
            let within = |info: &CrackFloorNumberRewardInfo, n| {
                info.start_crack_floor_number <= n && n <= info.end_crack_floor_number
            };
            numbered().filter(|(n, _)| within(&paid, *n)).for_each(|(_, f)| gains.add_goods(f.gold, &f.items));
            let fast = numbered().filter(|(n, _)| within(&limit_paid, *n));
            fast.for_each(|(_, f)| gains.add_goods(f.limit_gold, &f.limit_items));
            let reward = gains.pay(tx, uid, &[])?;
            tx.execute(
                "INSERT OR REPLACE INTO crack_progress (uid, region, best, paid, limit_paid, week)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    uid,
                    region,
                    before.achievement_number.max(reached),
                    before.reward_number.max(reached),
                    before.limit_reward_number.max(limit_reached),
                    week
                ],
            )?;
            let this_week = week_number(now_ms());
            Ok(CrackEnd {
                wealth: reward.result_wealth,
                items: reward.changed_item_datas,
                progress: progress(tx, uid, region, this_week)?,
                paid,
                limit_paid,
                new_week: week != this_week,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn numbers(end: &CrackEnd) -> (u16, u16, u16) {
        (end.progress.achievement_number, end.progress.reward_number, end.progress.limit_reward_number)
    }

    #[test]
    fn every_floor_pays_once_a_week() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        set(&s, "UPDATE accounts SET faith_lv = 60");
        let play = |floor, reached, limit| {
            let key = s.start_crack(ACC, 1, floor, &[main])?;
            s.end_crack(ACC, key, reached, limit)
        };
        // Floors 1 to 3 pay item 911 five times each, and five more for a fast victory.
        let first = play(1, 3, 2).unwrap();
        assert_eq!((numbers(&first), count_of(&s, 911)), ((3, 3, 2), 25));
        assert_eq!((first.paid.start_crack_floor_number, first.paid.end_crack_floor_number), (1, 3));
        let again = play(1, 3, 3).unwrap();
        assert_eq!((numbers(&again), count_of(&s, 911)), ((3, 3, 3), 30));
        assert_eq!(again.paid, CrackFloorNumberRewardInfo::default());
        assert_eq!(refusal(play(5, 5, 5)), GameError::WrongCrackFloor);
        assert_eq!(refusal(play(0, 1, 1)), GameError::WrongCrackFloor);
        // Giving up before the first victory, whatever number the client sends.
        assert_eq!(numbers(&play(4, 0, 0).unwrap()), (3, 3, 3));
        assert_eq!(numbers(&play(4, 3, 9).unwrap()), (3, 3, 3));
        assert_eq!(count_of(&s, 911), 30);
        // A new week pays again and keeps the highest floor.
        set(&s, "UPDATE crack_progress SET week = week - 1");
        let next = play(3, 3, 0).unwrap();
        assert_eq!((numbers(&next), count_of(&s, 911)), ((3, 3, 0), 45));
        assert_eq!(numbers(&play(4, 999, 999).unwrap()).0, 45, "more floors than there are");
    }

    #[test]
    fn a_crack_battle_ends_once_and_floors_need_faith() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        let key = s.start_crack(ACC, 1, 1, &[main]).unwrap();
        s.end_crack(ACC, key, 1, 1).unwrap();
        assert_eq!(refusal(s.end_crack(ACC, key, 1, 1)), GameError::UnknownBattle);
        set(&s, "UPDATE crack_progress SET best = 9");
        assert_eq!(refusal(s.start_crack(ACC, 1, 10, &[main])), GameError::CrackNeedsFaith);
        set(&s, "UPDATE accounts SET faith_lv = 60");
        s.start_crack(ACC, 1, 10, &[main]).unwrap();
        assert_eq!(refusal(s.start_crack(ACC, 9, 1, &[main])), GameError::WrongCrackRegion);
    }

    #[test]
    fn the_deep_crack_is_open_for_its_week_and_starts_over() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        let region = deep_crack(now_ms()).deep_crack_use_crack_floor_id;
        let other = if region == 101 { 102 } else { 101 };
        assert_eq!(refusal(s.start_crack(ACC, other, 1, &[main])), GameError::WrongCrackRegion);
        let key = s.start_crack(ACC, region, 1, &[main]).unwrap();
        // The battle began last week, so it pays, but this week still starts at the bottom.
        set(&s, "UPDATE active_battles SET started_at_ms = started_at_ms - 7 * 86400000");
        let end = s.end_crack(ACC, key, 2, 1).unwrap();
        assert_eq!((end.new_week, end.paid.end_crack_floor_number, numbers(&end)), (true, 2, (0, 0, 0)));
        assert_eq!(refusal(s.start_crack(ACC, region, 2, &[main])), GameError::WrongCrackFloor);
        let key = s.start_crack(ACC, region, 1, &[main]).unwrap();
        assert_eq!(numbers(&s.end_crack(ACC, key, 2, 1).unwrap()), (2, 2, 1));
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.cracks[0].achievement_number, 2);
    }
}
