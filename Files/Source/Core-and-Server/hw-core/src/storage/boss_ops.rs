//! Boss battles. A boss beaten today can be cleared again without a battle.

use anyhow::Result;
use rusqlite::{params, Transaction};

use crate::dto::{BossChoiceData, ContentsTicketData, EventRewardData};
use crate::game_error::GameError;
use crate::reset_clock::day_number;
use crate::stage_tables::{stage_tables, Boss};
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::goals::{count, Deed};
use crate::storage::reward_ops::Gains;
use crate::storage::stage_ops::require_cleared;
use crate::storage::ticket_ops::{require_ticket, use_ticket};
use crate::storage::{now_ms, word, NormalizedStore};

type BossReward = (EventRewardData, Vec<ContentsTicketData>);

pub(super) fn beaten_today(tx: &Transaction, uid: i64, now: i64) -> Result<Vec<BossChoiceData>> {
    let mut bosses =
        tx.prepare("SELECT boss_id, difficulty FROM boss_clears WHERE uid = ?1 AND day = ?2 ORDER BY 1, 2")?;
    let bosses = bosses.query_map([uid, day_number(now)], |r| {
        Ok(BossChoiceData { boss_choice_id: word(r, 0)?, boss_choice_difficulty_level: word(r, 1)?, is_clear: 1 })
    })?;
    Ok(bosses.collect::<rusqlite::Result<_>>()?)
}

fn find(id: i32, difficulty: i32) -> Result<&'static Boss, GameError> {
    stage_tables().boss(id, difficulty).ok_or(GameError::UnknownBoss)
}

fn require_boss(tx: &Transaction, uid: i64, boss: &Boss, now: i64) -> Result<()> {
    let faith = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| word(r, 0))?;
    if faith < boss.faith {
        return Err(GameError::BossNeedsFaith.into());
    }
    require_cleared(tx, uid, boss.stage, boss.dungeon)?;
    require_ticket(tx, uid, boss.ticket, now)
}

fn pay(tx: &Transaction, uid: i64, boss: &Boss, heroes: &[i64], now: i64) -> Result<BossReward> {
    let tickets = use_ticket(tx, uid, boss.ticket, now)?;
    count(tx, uid, Deed::BeatBoss, 1)?;
    Ok((Gains::roll([boss.reward])?.pay(tx, uid, heroes)?, tickets))
}

impl NormalizedStore {
    pub fn start_boss(&self, account_id: &str, id: i32, difficulty: i32, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            require_boss(tx, uid, find(id, difficulty)?, now_ms())?;
            let party = check_party(tx, uid, party, 1, &[])?;
            start_battle(tx, uid, BattleKind::Boss, id, difficulty, &party)
        })
    }

    /// The client asks for this only after a victory; the request itself does not say so.
    pub fn end_boss(&self, account_id: &str, key: i64) -> Result<BossReward> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::Boss)?;
            tx.execute(
                "INSERT OR REPLACE INTO boss_clears (uid, boss_id, difficulty, day) VALUES (?1, ?2, ?3, ?4)",
                params![uid, battle.id, battle.detail, day_number(battle.started_at_ms)],
            )?;
            pay(tx, uid, find(battle.id, battle.detail)?, &battle.heroes, now_ms())
        })
    }

    pub fn sweep_boss(&self, account_id: &str, id: i32, difficulty: i32) -> Result<BossReward> {
        self.change(account_id, |tx, uid| {
            let (boss, now) = (find(id, difficulty)?, now_ms());
            require_boss(tx, uid, boss, now)?;
            let beaten = "SELECT 1 FROM boss_clears WHERE uid = ?1 AND boss_id = ?2 AND difficulty = ?3 AND day = ?4";
            if !tx.prepare(beaten)?.exists(params![uid, id, difficulty, day_number(now)])? {
                return Err(GameError::BossNotBeaten.into());
            }
            pay(tx, uid, boss, &[], now)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn ready() -> (Dir, NormalizedStore, i64) {
        let (dir, s) = store();
        let main = protagonist(&s);
        set(&s, "UPDATE accounts SET faith_lv = 2; INSERT INTO stage_clears SELECT uid, 18, 1, 1 FROM accounts");
        (dir, s, main)
    }

    #[test]
    fn a_boss_needs_faith_a_stage_and_a_ticket() {
        let (_dir, s, main) = ready();
        let start = |id, difficulty| s.start_boss(ACC, id, difficulty, &[main]);
        assert_eq!(refusal(start(1, 99)), GameError::UnknownBoss);
        assert_eq!(refusal(start(1, 2)), GameError::BossNeedsFaith);
        set(&s, "UPDATE tickets SET count = 0; DELETE FROM stage_clears");
        assert_eq!(refusal(start(1, 1)), GameError::StageClosed);
        set(&s, "INSERT INTO stage_clears SELECT uid, 18, 1, 1 FROM accounts");
        start(1, 1).unwrap();
        let today = crate::reset_clock::day_number(crate::storage::now_ms());
        set(&s, &format!("INSERT OR REPLACE INTO tickets SELECT uid, 2, 0, 0, {today} FROM accounts"));
        assert_eq!(refusal(start(1, 1)), GameError::NotEnoughTickets);
    }

    #[test]
    fn a_boss_pays_once_and_can_be_swept_on_the_same_day() {
        let (_dir, s, main) = ready();
        let stigmata = || s.load_account_bundle(ACC).unwrap().weapons.len();
        assert_eq!(refusal(s.sweep_boss(ACC, 1, 1)), GameError::BossNotBeaten);
        let key = s.start_boss(ACC, 1, 1, &[main]).unwrap();
        let (_, tickets) = s.end_boss(ACC, key).unwrap();
        assert_eq!((tickets[0].count, stigmata()), (2, 3));
        assert_eq!(refusal(s.end_boss(ACC, key)), GameError::UnknownBattle);
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.bosses.len(), 1);
        s.sweep_boss(ACC, 1, 1).unwrap();
        s.sweep_boss(ACC, 1, 1).unwrap();
        assert_eq!((refusal(s.sweep_boss(ACC, 1, 1)), stigmata()), (GameError::NotEnoughTickets, 9));
        // Tomorrow the boss must be beaten again.
        set(&s, "UPDATE boss_clears SET day = day - 1; UPDATE tickets SET day = day - 1");
        assert_eq!(refusal(s.sweep_boss(ACC, 1, 1)), GameError::BossNotBeaten);
        assert!(s.load_account_bundle(ACC).unwrap().stages.bosses.is_empty());
    }
}
