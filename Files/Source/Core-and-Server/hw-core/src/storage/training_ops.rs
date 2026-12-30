//! Special training. The best score of every opponent counts, and the sum opens rewards.
//! The first time an opponent's target score is reached pays too.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

use crate::dto::{EventRewardData, SpecialTraningData};
use crate::game_error::GameError;
use crate::mission_tables::{goods, mission_tables};
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::ledger::{self, Changes};
use crate::storage::reward_ops::Gains;
use crate::storage::{byte, NormalizedStore};

/// How a training battle ended.
#[derive(Debug)]
pub struct TrainingEnd {
    /// The best one, which may be an earlier one.
    pub record: SpecialTraningData,
    pub total: i64,
    pub reward: EventRewardData,
}

pub(super) fn total_score(conn: &Connection, uid: i64) -> Result<i64> {
    let sql = "SELECT COALESCE(SUM(best_score), 0) FROM special_training_records WHERE uid = ?1";
    Ok(conn.query_row(sql, [uid], |r| r.get(0))?)
}

fn load_records(conn: &Connection, uid: i64) -> Result<Vec<SpecialTraningData>> {
    let mut stmt = conn.prepare(
        "SELECT table_id, best_score, heroes_json FROM special_training_records WHERE uid = ?1 ORDER BY table_id",
    )?;
    let rows = stmt.query_map([uid], |r| Ok((byte(r, 0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?;
    let mut records = Vec::new();
    for row in rows {
        let (special_traning_table_id, score, heroes) = row?;
        // The party is only for show; an unreadable one is an empty one.
        let heroes: Vec<i32> = serde_json::from_str(&heroes).unwrap_or_default();
        let hero = |i: usize| heroes.get(i).copied().unwrap_or(0);
        records.push(SpecialTraningData {
            special_traning_table_id,
            score: score.clamp(0, u32::MAX.into()) as u32,
            hero_table_id1: hero(0),
            hero_table_id2: hero(1),
            hero_table_id3: hero(2),
            hero_table_id4: hero(3),
            hero_table_id5: hero(4),
            hero_table_id6: hero(5),
            hero_table_id7: hero(6),
            hero_table_id8: hero(7),
        });
    }
    records.retain(|r| mission_tables().training.contains_key(&r.special_traning_table_id));
    Ok(records)
}

impl NormalizedStore {
    pub fn training_records(&self, account_id: &str) -> Result<Vec<SpecialTraningData>> {
        self.change(account_id, |tx, uid| load_records(tx, uid))
    }

    pub fn start_special_training(&self, account_id: &str, id: u8, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            if !mission_tables().training.contains_key(&id) {
                return Err(GameError::UnknownTraining.into());
            }
            let party = check_party(tx, uid, party, 1, &[])?;
            start_battle(tx, uid, BattleKind::SpecialTraining, id.into(), 0, &party)
        })
    }

    /// A lower score than the best one changes nothing.
    pub fn end_special_training(&self, account_id: &str, key: i64, score: u32) -> Result<TrainingEnd> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::SpecialTraining)?;
            let id = u8::try_from(battle.id).map_err(|_| GameError::UnknownTraining)?;
            let (target, reward) = *mission_tables().training.get(&id).ok_or(GameError::UnknownTraining)?;
            let sql = "SELECT best_score FROM special_training_records WHERE uid = ?1 AND table_id = ?2";
            let before: Option<i64> = tx.query_row(sql, params![uid, id], |r| r.get(0)).optional()?;
            let first = before.unwrap_or(0) < target && i64::from(score) >= target;
            let mut heroes = Vec::new();
            for idx in &battle.heroes {
                let sql = "SELECT hero_table_id FROM heroes WHERE hero_idx = ?1";
                heroes.push(tx.query_row(sql, [idx], |r| r.get::<_, i32>(0))?);
            }
            tx.execute(
                "INSERT INTO special_training_records (uid, table_id, best_score, heroes_json, clear_count)
                 VALUES (?1, ?2, ?3, ?4, 1)
                 ON CONFLICT(uid, table_id) DO UPDATE SET
                    heroes_json = CASE WHEN excluded.best_score > best_score THEN excluded.heroes_json ELSE heroes_json END,
                    best_score = MAX(best_score, excluded.best_score),
                    clear_count = clear_count + 1",
                params![uid, id, score, serde_json::to_string(&heroes)?],
            )?;
            let record = load_records(tx, uid)?.into_iter().find(|r| r.special_traning_table_id == id);
            Ok(TrainingEnd {
                record: record.ok_or(GameError::UnknownTraining)?,
                total: total_score(tx, uid)?,
                reward: Gains::roll(first.then_some(reward))?.pay(tx, uid, &battle.heroes)?,
            })
        })
    }

    /// Pays every reward up to `level`.
    pub fn claim_training(&self, account_id: &str, level: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let rewards = &mission_tables().training_rewards;
            let sql = "SELECT training_level FROM accounts WHERE uid = ?1";
            let paid = usize::from(tx.query_row(sql, [uid], |r| byte(r, 0))?);
            let wanted = usize::from(level);
            if wanted > rewards.len() {
                return Err(GameError::TrainingLevelMax.into());
            }
            if wanted <= paid {
                return Err(GameError::WrongTrainingLevel.into());
            }
            if total_score(tx, uid)? < rewards[wanted - 1].0 {
                return Err(GameError::MissingTrainingScore.into());
            }
            tx.execute("UPDATE accounts SET training_level = ?1 WHERE uid = ?2", params![level, uid])?;
            ledger::grant(tx, uid, &goods(rewards[paid..wanted].iter().flat_map(|r| &r.1)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    #[test]
    fn training_scores_open_rewards() {
        let (_dir, s) = store();
        let fight = |id, score| {
            let key = s.start_special_training(ACC, id, &[protagonist(&s)]).unwrap();
            s.end_special_training(ACC, key, score).unwrap()
        };
        assert_eq!(refusal(s.start_special_training(ACC, 7, &[protagonist(&s)])), GameError::UnknownTraining);
        assert_eq!(refusal(s.claim_training(ACC, 1)), GameError::MissingTrainingScore);
        let TrainingEnd { record, total, .. } = fight(1, 1500);
        assert_eq!((record.score, record.hero_table_id1, record.hero_table_id2, total), (1500, 1, 0, 1500));
        assert_eq!(fight(1, 200).total, 1500, "only the best one counts");
        assert_eq!(fight(2, 2600).total, 4100);
        assert_eq!(s.training_records(ACC).unwrap().len(), 2);

        // Steps at 2000 and 4000 are paid together.
        assert_eq!(s.claim_training(ACC, 2).unwrap().items.len(), 2);
        assert_eq!(refusal(s.claim_training(ACC, 2)), GameError::WrongTrainingLevel);
        assert_eq!(refusal(s.claim_training(ACC, 0)), GameError::WrongTrainingLevel);
        assert_eq!(refusal(s.claim_training(ACC, 3)), GameError::MissingTrainingScore);
        assert_eq!(refusal(s.claim_training(ACC, 255)), GameError::TrainingLevelMax);
        let shown = s.load_account_bundle(ACC).unwrap().missions;
        assert_eq!((shown.training_level, shown.training_score), (2, 4100));
        assert!(fight(1, u32::MAX).total > i64::from(u32::MAX));
        s.claim_training(ACC, mission_tables().training_rewards.len() as u8).unwrap();
    }

    #[test]
    fn the_target_score_pays_once_for_each_opponent() {
        let (_dir, s) = store();
        let gold = |id, score| {
            let key = s.start_special_training(ACC, id, &[protagonist(&s)]).unwrap();
            s.end_special_training(ACC, key, score).unwrap().reward.result_wealth.unwrap().changed_gold
        };
        assert_eq!([9_999, 10_000, 9_000, 20_000].map(|score| gold(1, score)), [0, 50_000, 0, 0]);
        assert_eq!(gold(2, 10_000), 50_000);
    }
}
