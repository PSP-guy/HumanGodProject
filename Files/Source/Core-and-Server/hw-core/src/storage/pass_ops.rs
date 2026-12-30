//! Season passes. Points of missions raise the free and the paid row alike, so a pass bought late still pays every
//! level. Collecting a level uses up its points: what the client shows is collected levels plus open points.
//! A live event can have a pass of its own. It was sold for real money, so here everybody has it.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::{EventSeasonPassPointData, LiveEventSeasonPassData, SeasonPassData, SeasonPassPointData};
use crate::event_tables::Running;
use crate::game_error::GameError;
use crate::mission_tables::{goods, mission_tables, PassLevels, Season};
use crate::storage::event_ops::running;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{byte, now_ms, word, NormalizedStore};

/// One row of a pass.
#[derive(Debug, Clone, Copy, Default)]
struct Track {
    /// Not collected yet.
    points: u16,
    /// Highest collected level.
    level: u8,
}

fn per_level() -> u16 {
    mission_tables().values.pass_level_points
}

fn load(conn: &Connection, uid: i64, season: i32, paid: bool) -> Result<Track> {
    let sql = "SELECT points, level FROM season_progress WHERE uid = ?1 AND season_id = ?2 AND paid = ?3";
    let row =
        conn.query_row(sql, params![uid, season, paid], |r| Ok(Track { points: word(r, 0)?, level: byte(r, 1)? }));
    Ok(row.optional()?.unwrap_or_default())
}

fn save(tx: &Transaction, uid: i64, season: i32, paid: bool, track: Track) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO season_progress (uid, season_id, paid, points, level) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![uid, season, paid, track.points, track.level],
    )?;
    Ok(())
}

impl Track {
    /// The most points that still open a level.
    fn room(&self, pass: &PassLevels, paid: bool) -> u16 {
        (pass.levels(paid).len() as u16).saturating_sub(self.level.into()) * per_level()
    }
}

/// Adds to both rows and stops at the last level.
fn raise(tx: &Transaction, uid: i64, key: i32, pass: &PassLevels, points: u16) -> Result<[u16; 2]> {
    let mut after = [0; 2];
    for (paid, after) in [false, true].into_iter().zip(&mut after) {
        let mut track = load(tx, uid, key, paid)?;
        track.points = track.points.saturating_add(points).min(track.room(pass, paid));
        save(tx, uid, key, paid, track)?;
        *after = track.points;
    }
    Ok(after)
}

fn season_points(season_id: i32, [free, paid]: [u16; 2]) -> SeasonPassPointData {
    SeasonPassPointData { season_id, season_pass_default_point: free, season_pass_premium_point: paid }
}

pub(super) fn add_points(tx: &Transaction, uid: i64, points: u16, now: i64) -> Result<Vec<SeasonPassPointData>> {
    let add = |s: &Season| Ok(season_points(s.id, raise(tx, uid, s.id, &s.pass, points)?));
    mission_tables().seasons(now).map(add).collect()
}

/// The pass of an event is saved beside those of the seasons.
pub(super) fn event_key(event: u16) -> i32 {
    -i32::from(event)
}

pub(super) fn event_pass(conn: &Connection, uid: i64, event: &Running) -> Result<Option<LiveEventSeasonPassData>> {
    if event.pass.is_none() {
        return Ok(None);
    }
    let key = event_key(event.id);
    let (free, paid) = (load(conn, uid, key, false)?, load(conn, uid, key, true)?);
    Ok(Some(LiveEventSeasonPassData {
        live_event_table_id: event.id,
        default_point: free.points,
        premium_point: paid.points,
        default_reward_lv: free.level,
        premium_reward_lv: paid.level,
        is_premium_pass: true,
    }))
}

/// Nothing for an event without a pass.
pub(super) fn add_event_points(
    tx: &Transaction,
    uid: i64,
    event: &Running,
    points: u16,
) -> Result<Option<EventSeasonPassPointData>> {
    let Some(pass) = &event.pass else { return Ok(None) };
    let [season_pass_default_point, season_pass_premium_point] = raise(tx, uid, event_key(event.id), pass, points)?;
    Ok(Some(EventSeasonPassPointData { live_event_id: event.id, season_pass_default_point, season_pass_premium_point }))
}

pub(super) fn is_bought(conn: &Connection, uid: i64, season: i32) -> Result<bool> {
    Ok(conn.prepare("SELECT 1 FROM season_passes WHERE uid = ?1 AND season_id = ?2")?.exists(params![uid, season])?)
}

fn open_season(id: i32, now: i64) -> Result<&'static Season, GameError> {
    let season = mission_tables().season(id).ok_or(GameError::UnknownSeason)?;
    season.is_open(now).then_some(season).ok_or(GameError::SeasonOver)
}

/// Collected levels of one row.
#[derive(Debug)]
pub struct PassPaid {
    pub changes: Changes,
    /// Points that are left.
    pub points: u16,
    pub level: u8,
}

/// Collects every level the points reach.
fn claim(tx: &Transaction, uid: i64, key: i32, pass: &PassLevels, paid: bool) -> Result<PassPaid> {
    let mut track = load(tx, uid, key, paid)?;
    let levels = pass.levels(paid).get(usize::from(track.level)..).unwrap_or_default();
    if levels.is_empty() {
        return Err(GameError::PassFinished.into());
    }
    let count = usize::from(track.points / per_level()).min(levels.len());
    if count == 0 {
        return Err(GameError::MissingPassPoints.into());
    }
    let mut reward = goods(levels[..count].iter().flatten());
    // A background can be owned only once and must not block everything else.
    let mut owned = tx.prepare("SELECT 1 FROM lobbies WHERE uid = ?1 AND lobby_id = ?2")?;
    let mut known = Vec::new();
    for good in &reward {
        if let Good::Lobby(id) = good {
            if owned.exists(params![uid, id])? {
                known.push(*good);
            }
        }
    }
    reward.retain(|good| !known.contains(good));
    track.level += count as u8;
    track.points -= count as u16 * per_level();
    save(tx, uid, key, paid, track)?;
    Ok(PassPaid { changes: ledger::grant(tx, uid, &reward)?, points: track.points, level: track.level })
}

/// Buys whole levels for crystals.
fn buy_levels(tx: &Transaction, uid: i64, key: i32, pass: &PassLevels, levels: u8) -> Result<(Changes, [u16; 2])> {
    if levels == 0 {
        return Err(GameError::InvalidValues.into());
    }
    let points = u16::from(levels) * per_level();
    let track = load(tx, uid, key, false)?;
    // The last level may need only a part of the points.
    if track.points + points >= track.room(pass, false) + per_level() {
        return Err(GameError::PassFinished.into());
    }
    let price = i32::from(levels) * mission_tables().values.pass_level_price;
    Ok((ledger::consume_crystals(tx, uid, price)?, raise(tx, uid, key, pass, points)?))
}

impl NormalizedStore {
    /// Only the seasons that run now.
    pub fn season_passes(&self, account_id: &str) -> Result<Vec<SeasonPassData>> {
        self.change(account_id, |tx, uid| {
            let show = |season: &Season| {
                let (free, paid) = (load(tx, uid, season.id, false)?, load(tx, uid, season.id, true)?);
                Ok(SeasonPassData {
                    season_id: season.id,
                    is_premium_season_pass: is_bought(tx, uid, season.id)?,
                    default_point: free.points,
                    premium_point: paid.points,
                    default_season_pass_reward_lv: free.level,
                    premium_season_pass_reward_lv: paid.level,
                })
            };
            mission_tables().seasons(now_ms()).map(show).collect()
        })
    }

    pub fn claim_pass(&self, account_id: &str, season: i32, paid: bool) -> Result<PassPaid> {
        self.change(account_id, |tx, uid| {
            let season = open_season(season, now_ms())?;
            if paid && !is_bought(tx, uid, season.id)? {
                return Err(GameError::PassNotBought.into());
            }
            claim(tx, uid, season.id, &season.pass, paid)
        })
    }

    pub fn buy_pass_levels(&self, account_id: &str, season: i32, levels: u8) -> Result<(Changes, SeasonPassPointData)> {
        self.change(account_id, |tx, uid| {
            let season = open_season(season, now_ms())?;
            let (changes, points) = buy_levels(tx, uid, season.id, &season.pass, levels)?;
            Ok((changes, season_points(season.id, points)))
        })
    }

    pub fn claim_event_pass(&self, account_id: &str, event: u16, paid: bool) -> Result<PassPaid> {
        self.change(account_id, |tx, uid| {
            let event = running(tx, uid, event, now_ms())?;
            claim(tx, uid, event_key(event.id), event.pass.as_ref().ok_or(GameError::EventOver)?, paid)
        })
    }

    /// Returns also the points of the free and of the paid row.
    pub fn buy_event_pass_levels(&self, account_id: &str, event: u16, levels: u8) -> Result<(Changes, [u16; 2])> {
        self.change(account_id, |tx, uid| {
            let event = running(tx, uid, event, now_ms())?;
            buy_levels(tx, uid, event_key(event.id), event.pass.as_ref().ok_or(GameError::EventOver)?, levels)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::goals::{count, Deed};
    use crate::storage::test_support::*;

    /// A running season with a background among its paid rewards.
    fn season() -> &'static Season {
        let now = mission_tables().season_time().start;
        CLOCK.set(Some(now));
        let has_lobby =
            |s: &&Season| goods(s.pass.levels(true).iter().flatten()).iter().any(|g| matches!(g, Good::Lobby(_)));
        mission_tables().seasons(now).find(has_lobby).unwrap()
    }

    fn shown(s: &NormalizedStore, id: i32) -> SeasonPassData {
        s.season_passes(ACC).unwrap().into_iter().find(|p| p.season_id == id).unwrap()
    }

    fn work(s: &NormalizedStore, points: u16) -> Vec<SeasonPassPointData> {
        s.change(ACC, |tx, uid| add_points(tx, uid, points, now_ms())).unwrap()
    }

    fn buy(s: &NormalizedStore, id: i32) {
        set(s, &format!("INSERT INTO season_passes (uid, season_id) SELECT uid, {id} FROM accounts"));
    }

    #[test]
    fn passes_level_up_with_missions() {
        let (_dir, s) = store();
        let id = season().id;
        let max = season().pass.levels(true).len() as u8;
        assert_eq!(refusal(s.claim_pass(ACC, id, false)), GameError::MissingPassPoints);
        assert_eq!(refusal(s.claim_pass(ACC, id, true)), GameError::PassNotBought);
        assert_eq!(refusal(s.claim_pass(ACC, 1, false)), GameError::UnknownSeason);
        assert_eq!(work(&s, 69).len(), mission_tables().seasons(now_ms()).count());
        assert_eq!(refusal(s.claim_pass(ACC, id, false)), GameError::MissingPassPoints);
        work(&s, 100);
        let got = s.claim_pass(ACC, id, false).unwrap();
        assert_eq!((got.level, got.points), (2, 169 - 140));
        // Bought late, the paid row still has every level.
        buy(&s, id);
        assert_eq!(s.claim_pass(ACC, id, true).unwrap().level, 2);
        (0..100).for_each(|_| drop(work(&s, 200)));
        let pass = shown(&s, id);
        assert_eq!((pass.default_point, pass.premium_point), (u16::from(max - 2) * 70, u16::from(max - 2) * 70));
        assert!(pass.is_premium_season_pass);
        for paid in [false, true] {
            assert_eq!(s.claim_pass(ACC, id, paid).unwrap().level, max);
            assert_eq!(refusal(s.claim_pass(ACC, id, paid)), GameError::PassFinished);
        }
        assert_eq!(work(&s, 200).iter().find(|p| p.season_id == id).unwrap().season_pass_default_point, 0);
    }

    #[test]
    fn levels_cost_crystals_up_to_the_last() {
        let (_dir, s) = store();
        let id = season().id;
        let max = season().pass.levels(false).len() as u8;
        protagonist(&s);
        set(&s, "UPDATE accounts SET cash = 0, cash_free = 99");
        assert_eq!(refusal(s.buy_pass_levels(ACC, id, 2)), GameError::NotEnoughCash);
        assert_eq!(refusal(s.buy_pass_levels(ACC, id, 0)), GameError::InvalidValues);
        let (paid, points) = s.buy_pass_levels(ACC, id, 1).unwrap();
        assert_eq!((paid.wealth.changed_cash_free, paid.wealth.cash_free), (-50, 49));
        assert_eq!((points.season_pass_default_point, points.season_pass_premium_point), (70, 70));
        set(&s, "UPDATE accounts SET cash_free = 100000");
        assert_eq!(refusal(s.buy_pass_levels(ACC, id, max)), GameError::PassFinished);
        assert_eq!(refusal(s.buy_pass_levels(ACC, id, 255)), GameError::PassFinished);
        s.buy_pass_levels(ACC, id, max - 1).unwrap();
        assert_eq!(refusal(s.buy_pass_levels(ACC, id, 1)), GameError::PassFinished);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.cash_free, 100_000 - i32::from(max - 1) * 50);
        assert_eq!(s.claim_pass(ACC, id, false).unwrap().level, max);
    }

    #[test]
    fn a_known_lobby_does_not_block_the_pass() {
        for known in [false, true] {
            let (_dir, s) = store();
            let season = season();
            let all = goods(season.pass.levels(true).iter().flatten());
            let lobby = *all.iter().find(|g| matches!(g, Good::Lobby(_))).unwrap();
            protagonist(&s);
            if known {
                grant(&s, lobby);
            }
            buy(&s, season.id);
            work(&s, u16::MAX);
            let got = s.claim_pass(ACC, season.id, true).unwrap();
            assert_eq!(got.changes.lobbies.len(), usize::from(!known));
            assert!(!got.changes.items.is_empty());
        }
    }

    #[test]
    fn the_pass_of_an_event_rises_with_its_missions() {
        let (_dir, s) = store();
        CLOCK.set(Some(1_798_160_400_000));
        s.choose_event(ACC, Some(31), 1, false).unwrap();
        s.load_login_bundle(ACC).unwrap();
        let pass = || s.event_state(ACC).unwrap().pass.unwrap();
        assert!(pass().is_premium_pass && pass().default_point == 0);
        assert_eq!(refusal(s.claim_event_pass(ACC, 31, false)), GameError::MissingPassPoints);
        s.change(ACC, |tx, uid| count(tx, uid, Deed::TakeTribute, 1)).unwrap();
        let (points, now) = s.claim_event_mission(ACC, 31, 1).unwrap();
        assert_eq!((points, now.unwrap().season_pass_default_point), (30, 30));
        set(&s, "UPDATE season_progress SET points = 250 WHERE season_id = -31");
        for paid in [false, true] {
            let got = s.claim_event_pass(ACC, 31, paid).unwrap();
            assert_eq!((got.level, got.points), (3, 40));
        }
        set(&s, "UPDATE accounts SET cash_free = 1000000");
        assert_eq!(s.buy_event_pass_levels(ACC, 31, 27).unwrap().1, [1890, 1890]);
        assert_eq!(refusal(s.buy_event_pass_levels(ACC, 31, 1)), GameError::PassFinished);
        assert_eq!(s.claim_event_pass(ACC, 31, false).unwrap().level, 30);
        assert_eq!(refusal(s.claim_event_pass(ACC, 31, false)), GameError::PassFinished);
        s.choose_event(ACC, Some(41), 1, false).unwrap();
        assert!(s.event_state(ACC).unwrap().pass.is_none());
        assert_eq!(refusal(s.claim_event_pass(ACC, 41, false)), GameError::EventOver);
        assert_eq!(refusal(s.buy_event_pass_levels(ACC, 31, 1)), GameError::EventOver);
    }
}
