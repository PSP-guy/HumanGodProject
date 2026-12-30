//! Total assault (WarGame): a map of regions, each a board game of up to 100 turns against a boss.
//!
//! The client simulates the board and uploads what changed. This file keeps the board, so that a region can be
//! continued after a restart, and decides what the client leaves to the server: phases, random seeds, divine points,
//! rest of beaten heroes and rewards.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use crate::dto::{
    WarGameAllSaveData, WarGameBuffEffectData, WarGameDivinityData, WarGameEndRewardData, WarGameEnemyPartyData,
    WarGameEnemyTurnData, WarGameHeroData, WarGameNodeObjectData, WarGamePartyData, WarGamePlayNodeData,
    WarGameRegionData, WarGameRewardData,
};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::mode_tables::{mode_tables, Region, War, WarBonus};
use crate::random;
use crate::storage::battle_state::{finish_battle, start_battle, BattleKind};
use crate::storage::ledger::{self, Changes};
use crate::storage::reward_ops::Gains;
use crate::storage::stage_ops::cleared;
use crate::storage::{byte, now_ms, word, NormalizedStore};

/// The client never shows more.
const MAX_POINTS: i32 = 99;
const MIN_PARTY_COST: i32 = 8;
const DEMIGOD_COST: i32 = 12;
const FULL_POLLUTION: u8 = 100;
const MOVES_PER_TURN: i8 = 1;
/// Kinds of enemy actions up to this one come from a card: a power, an announced and an immediate arrival.
/// The others are moves.
const LAST_CARD_ACTION: u8 = 3;
/// An arrival that is told one turn ahead.
const ANNOUNCED_ARRIVAL: u8 = 2;

/// `WarGameRespawnType` of the client.
const BEATEN: i8 = 0;
const CORRUPTED: i8 = 1;

type List<T> = Option<Vec<Option<Box<T>>>>;

fn rows<T>(list: List<T>) -> impl Iterator<Item = T> {
    list.into_iter().flatten().flatten().map(|row| *row)
}

/// How a phase ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Playing,
    Defeat,
    Victory,
}

impl From<u8> for PlayState {
    fn from(state: u8) -> Self {
        match state {
            2 => Self::Defeat,
            3 => Self::Victory,
            _ => Self::Playing,
        }
    }
}

/// What the login needs.
#[derive(Debug, Clone, Default)]
pub struct WarState {
    /// The running one with its difficulty and region; zeros for none.
    pub war: u8,
    pub difficulty: u8,
    pub region: u8,
    pub records: Vec<WarGameRewardData>,
}

/// Everything in the region that is being played.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Board {
    pub play: WarGamePlayNodeData,
    pub nodes: Vec<WarGameNodeObjectData>,
    pub divinities: Vec<WarGameDivinityData>,
    pub parties: Vec<WarGamePartyData>,
    pub enemies: Vec<WarGameEnemyPartyData>,
    /// Heroes who rest, or did.
    pub heroes: Vec<WarGameHeroData>,
}

/// Answer to the end of a phase or a battle.
#[derive(Debug)]
pub struct Turn {
    pub board: Board,
    /// `None` while the region goes on.
    pub end: Option<WarGameEndRewardData>,
}

fn is_dead(hps: &Option<Vec<i32>>) -> bool {
    hps.as_ref().is_some_and(|hps| !hps.is_empty() && hps.iter().all(|hp| *hp <= 0))
}

fn members(party: &WarGamePartyData) -> impl Iterator<Item = i64> + '_ {
    party.hero_slot_datas.iter().flatten().flatten().map(|slot| slot.hero_idx).filter(|idx| *idx > 0)
}

fn points(n: i32) -> i16 {
    n.clamp(0, MAX_POINTS) as i16
}

impl Board {
    fn new(war: &War, region: &Region, bonus: WarBonus) -> Self {
        let play = WarGamePlayNodeData {
            now_phase_count: 1,
            player_divine_point: points(war.points + bonus.start_points),
            player_hp: war.hp + bonus.hp,
            enemy_boss_hp: region.boss_hp,
            player_buff_datas: Some(Vec::new()),
            enemy_boss_buff_datas: Some(Vec::new()),
            random_seed: new_seed(),
            ..Default::default()
        };
        Self { play, ..Default::default() }
    }

    /// Player and enemy take a phase each in every turn.
    fn turn(&self) -> u8 {
        self.play.now_phase_count.div_ceil(2)
    }

    fn is_player_phase(&self) -> bool {
        self.play.now_phase_count % 2 == 1
    }

    /// Takes over what the client changed since the last upload.
    fn merge(&mut self, save: Option<Box<WarGameAllSaveData>>) {
        let Some(save) = save else { return };
        for state in rows(save.war_game_play_node_save_data) {
            self.play.player_divine_point = points(state.player_divine_point.into());
            self.play.player_bonus_level = state.bonus_level;
            self.play.player_hp = state.player_hp;
            self.play.player_buff_datas = state.player_buff_datas.or_else(|| Some(Vec::new()));
            self.play.enemy_boss_hp = state.enemy_boss_hp;
            self.play.enemy_boss_buff_datas = state.enemy_boss_buff_datas.or_else(|| Some(Vec::new()));
            self.play.random_used_count = state.random_used_count;
        }
        for node in rows(save.war_game_node_object_save_datas) {
            self.nodes.retain(|n| n.node_table_id != node.node_table_id);
            self.nodes.push(WarGameNodeObjectData {
                node_table_id: node.node_table_id,
                occupation_state: node.occupation_state,
                is_active: node.is_active,
            });
        }
        rows(save.war_game_party_datas).for_each(|party| self.put_party(party));
        rows(save.war_game_enemy_party_datas).for_each(|party| self.put_enemy(party));
    }

    /// Replaces the party with this number. A beaten or corrupted one leaves the board and its heroes rest.
    fn put_party(&mut self, party: WarGamePartyData) {
        let heroes: HashSet<i64> = members(&party).collect();
        // The client does not always report a party that went home. Its heroes in another party prove it.
        self.parties.retain(|p| p.party_idx != party.party_idx && !members(p).any(|idx| heroes.contains(&idx)));
        let (corrupted, dead) = (party.pollution_level >= FULL_POLLUTION, is_dead(&party.hero_cur_hps));
        if !corrupted && !dead && party.party_position_node_id != 0 {
            self.parties.push(party);
            return;
        }
        let (turns, kind) = match (corrupted, dead) {
            (true, _) => (9, CORRUPTED),
            (false, true) => (3, BEATEN),
            _ => (1, BEATEN),
        };
        self.heroes.retain(|h| !heroes.contains(&h.hero_idx));
        let respawn_turn = self.turn().saturating_add(turns);
        self.heroes.extend(members(&party).map(|hero_idx| WarGameHeroData {
            hero_idx,
            respawn_turn,
            respawn_type: kind,
        }));
    }

    fn put_enemy(&mut self, party: WarGameEnemyPartyData) {
        self.enemies.retain(|p| p.enemy_party_idx != party.enemy_party_idx);
        if !is_dead(&party.monster_cur_hps) && party.enemy_party_position_node_id != 0 {
            self.enemies.push(party);
        }
    }

    /// Remembers what the enemy does. The part that came from a card counts as used when a battle interrupts it.
    fn enemy_moves(&mut self, turn: Option<Box<WarGameEnemyTurnData>>) {
        let Some(turn) = turn else { return };
        let used = self.play.cur_enemy_used_required_turn_data.get_or_insert_default();
        used.card_table_id = turn.card_table_id;
        let from_card = turn.war_game_enemy_simulation_datas.iter().flatten().flatten();
        let from_card = from_card.filter(|a| (1..=LAST_CARD_ACTION).contains(&a.r#type)).cloned();
        used.war_game_enemy_simulation_datas
            .get_or_insert_default()
            .extend(from_card.map(|action| Some(Box::new(*action))));
        self.play.cur_enemy_turn_data = Some(turn);
    }

    /// The client reports the start of each phase: the one of the enemy with its plan, the one of the player without.
    fn next_phase(&mut self, plan: Option<Box<WarGameEnemyTurnData>>, regen: i32) {
        if self.is_player_phase() || plan.is_some() {
            // A plan in the phase of the enemy is the same one again, after an answer that was lost.
            if self.is_player_phase() {
                self.play.now_phase_count = self.play.now_phase_count.saturating_add(1);
            }
            self.play.cur_enemy_used_required_turn_data = None;
            self.enemy_moves(plan);
            return;
        }
        self.play.now_phase_count = self.play.now_phase_count.saturating_add(1);
        // The arrivals announced in this phase happen in the next one of the enemy.
        // Only a card with arrivals may go back: the client looks for their parties on it and stops without them.
        let mut announced = self.play.cur_enemy_used_required_turn_data.take();
        if let Some(turn) = &announced {
            let mut actions = turn.war_game_enemy_simulation_datas.iter().flatten().flatten();
            if !actions.any(|a| a.r#type == ANNOUNCED_ARRIVAL) {
                announced = None;
            }
        }
        self.play.pre_enemy_announce_turn_data = announced;
        self.play.cur_enemy_turn_data = None;
        self.play.player_divine_point = points(i32::from(self.play.player_divine_point) + regen);
        self.play.random_seed = new_seed();
        self.play.random_used_count = 0;
        self.refresh_parties();
    }

    /// The client does the same at the start of a turn, but neither tells it nor repeats it after a restart.
    fn refresh_parties(&mut self) {
        let turn = self.turn();
        let expire = |buffs: &mut Option<Vec<Option<Box<WarGameBuffEffectData>>>>| {
            buffs
                .iter_mut()
                .for_each(|b| b.retain(|b| b.as_ref().is_some_and(|b| b.end_turn == 0 || b.end_turn > turn)));
        };
        for party in &mut self.parties {
            (party.move_count, party.is_rest) = (MOVES_PER_TURN, 0);
            expire(&mut party.hero_buff_datas);
        }
        self.enemies.iter_mut().for_each(|enemy| expire(&mut enemy.monster_buff_datas));
        expire(&mut self.play.player_buff_datas);
        expire(&mut self.play.enemy_boss_buff_datas);
    }

    /// Heroes who left for good, for example through a restored save, leave the board with their party.
    fn drop_missing(&mut self, owned: &HashSet<i64>) {
        self.parties.retain(|p| members(p).all(|idx| owned.contains(&idx)));
        self.heroes.retain(|h| owned.contains(&h.hero_idx));
    }
}

/// The client feeds it to a generator that takes 32 bits.
fn new_seed() -> i64 {
    random::below(i32::MAX as u64) as i64 + 1
}

/// The running war with its region.
struct Run {
    war: &'static War,
    region: u8,
    cleared: HashSet<u8>,
}

impl Run {
    fn load(conn: &Connection, uid: i64, id: u8) -> Result<Self> {
        let sql = "SELECT war_id, war_difficulty, war_region FROM accounts WHERE uid = ?1";
        let (war, difficulty, region) = conn.query_row(sql, [uid], |r| Ok((byte(r, 0)?, byte(r, 1)?, byte(r, 2)?)))?;
        let war = mode_tables().war(war, difficulty).filter(|w| w.id == id).ok_or(GameError::WarNotStarted)?;
        let mut stmt = conn.prepare("SELECT region_id FROM war_regions WHERE uid = ?1")?;
        let cleared = stmt.query_map([uid], |r| byte(r, 0))?.collect::<rusqlite::Result<_>>()?;
        Ok(Self { war, region, cleared })
    }

    fn bonus(&self) -> WarBonus {
        let regions = self.war.regions.iter().filter(|r| self.cleared.contains(&r.id));
        mode_tables().war_bonus(regions.flat_map(|r| r.buffs.iter().copied()))
    }

    /// Divine points for a new turn.
    fn regen(&self, board: &Board) -> i32 {
        let buffs = board.play.player_buff_datas.iter().flatten().flatten().map(|b| b.effect_table_id);
        self.war.regen + self.bonus().points + mode_tables().war_bonus(buffs).points
    }

    /// A region opens next to a cleared one, some also after a stage of the main story.
    fn require_open(&self, tx: &Transaction, uid: i64, region: &Region) -> Result<()> {
        if self.cleared.contains(&region.id) {
            return Err(GameError::WarRegionCleared.into());
        }
        let (stages, _) = cleared(tx, uid)?;
        let reached = region.after.is_empty() || region.after.iter().any(|id| self.cleared.contains(id));
        if !reached || !region.stages.iter().all(|id| stages.contains(id)) {
            return Err(GameError::WarRegionClosed.into());
        }
        Ok(())
    }

    fn board(&self, tx: &Transaction, uid: i64) -> Result<Board> {
        load_board(tx, uid)?.filter(|_| self.region != 0).ok_or(GameError::WarRegionNotPlaying.into())
    }
}

/// An unreadable board is no board: the region starts over.
fn load_board(tx: &Transaction, uid: i64) -> Result<Option<Board>> {
    let json: Option<String> =
        tx.query_row("SELECT board_json FROM war_boards WHERE uid = ?1", [uid], |r| r.get(0)).optional()?;
    let Some(mut board) = json.and_then(|json| serde_json::from_str::<Board>(&json).ok()) else { return Ok(None) };
    let mut stmt = tx.prepare("SELECT hero_idx FROM heroes WHERE uid = ?1")?;
    board.drop_missing(&stmt.query_map([uid], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?);
    Ok(Some(board))
}

fn save_board(tx: &Transaction, uid: i64, board: &mut Board) -> Result<()> {
    board.play.update_time = now_ms();
    let sql = "INSERT INTO war_boards (uid, board_json) VALUES (?1, ?2)
               ON CONFLICT(uid) DO UPDATE SET board_json = excluded.board_json";
    tx.execute(sql, params![uid, serde_json::to_string(board)?])?;
    Ok(())
}

fn leave_region(tx: &Transaction, uid: i64) -> Result<()> {
    tx.execute("DELETE FROM war_boards WHERE uid = ?1", [uid])?;
    tx.execute(
        "DELETE FROM active_battles WHERE uid = ?1 AND battle_kind = ?2",
        params![uid, BattleKind::Wargame.name()],
    )?;
    tx.execute("UPDATE accounts SET war_region = 0 WHERE uid = ?1", [uid])?;
    Ok(())
}

/// Ends the war. What it has paid stays.
fn leave_war(tx: &Transaction, uid: i64) -> Result<()> {
    leave_region(tx, uid)?;
    tx.execute("DELETE FROM war_regions WHERE uid = ?1", [uid])?;
    tx.execute("UPDATE accounts SET war_id = 0, war_difficulty = 0 WHERE uid = ?1", [uid])?;
    Ok(())
}

fn load_record(conn: &Connection, uid: i64, war: u8) -> Result<WarGameRewardData> {
    let sql = "SELECT cleared, exp, reward_level FROM war_records WHERE uid = ?1 AND war_id = ?2";
    let found = conn.query_row(sql, params![uid, war], |r| Ok((byte(r, 0)?, r.get(1)?, word(r, 2)?))).optional()?;
    let (cleared, progress_exp, progress_reward_level) = found.unwrap_or_default();
    let bit = |difficulty: u8| cleared >> (difficulty - 1) & 1;
    Ok(WarGameRewardData {
        war_game_table_id: war,
        is_clear_difficulty1: bit(1),
        is_clear_difficulty2: bit(2),
        is_clear_difficulty3: bit(3),
        progress_exp,
        progress_reward_level,
    })
}

pub(super) fn load_war(conn: &Connection, uid: i64) -> Result<WarState> {
    let ids: std::collections::BTreeSet<u8> = mode_tables().wars.iter().map(|w| w.id).collect();
    let records = ids.into_iter().map(|id| load_record(conn, uid, id)).collect::<Result<_>>()?;
    let sql = "SELECT war_id, war_difficulty, war_region FROM accounts WHERE uid = ?1";
    let (war, difficulty, region) = conn.query_row(sql, [uid], |r| Ok((byte(r, 0)?, byte(r, 1)?, byte(r, 2)?)))?;
    Ok(match mode_tables().war(war, difficulty) {
        Some(_) => WarState { war, difficulty, region, records },
        None => WarState { records, ..Default::default() },
    })
}

/// Opens stages of the main story and returns the new ones. The client would take back the stars of the others.
fn open_stages(tx: &Transaction, uid: i64, stages: &[i32]) -> Result<Vec<i32>> {
    let sql = "INSERT OR IGNORE INTO stage_clears (uid, stage_id, goals, clear_count) VALUES (?1, ?2, 0, 0)";
    let mut opened = Vec::new();
    for id in stages {
        if tx.execute(sql, params![uid, id])? == 1 {
            opened.push(*id);
        }
    }
    Ok(opened)
}

/// Pays a cleared region, and the whole war together with its last one.
fn win_region(tx: &Transaction, uid: i64, run: &Run) -> Result<WarGameEndRewardData> {
    let region = run.war.region(run.region).ok_or(GameError::UnknownWarRegion)?;
    leave_region(tx, uid)?;
    tx.execute("INSERT OR IGNORE INTO war_regions (uid, region_id) VALUES (?1, ?2)", params![uid, region.id])?;
    let done = |id: &u8| *id == region.id || run.cleared.contains(id);
    let is_clear_war_game = run.war.goals.iter().all(done);
    let mut rewards = vec![region.reward];
    let bit = if is_clear_war_game { 1 << (run.war.difficulty - 1) } else { 0 };
    tx.execute(
        "INSERT INTO war_records (uid, war_id, cleared, exp) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(uid, war_id) DO UPDATE SET cleared = cleared | excluded.cleared,
             exp = MIN(exp + excluded.exp, 2147483647)",
        params![uid, run.war.id, bit, region.exp],
    )?;
    if is_clear_war_game {
        rewards.push(run.war.reward);
        leave_war(tx, uid)?;
    }
    Ok(WarGameEndRewardData {
        is_clear_region: true,
        is_clear_war_game,
        add_progress_exp: region.exp,
        event_reward_data: Some(Box::new(Gains::roll(rewards)?.pay(tx, uid, &[])?)),
        clear_reward_event_i_ds: Some(open_stages(tx, uid, &region.opens)?),
        stage_latest_update_time: now_ms(),
    })
}

fn lost() -> WarGameEndRewardData {
    WarGameEndRewardData {
        clear_reward_event_i_ds: Some(Vec::new()),
        stage_latest_update_time: now_ms(),
        ..Default::default()
    }
}

/// Checks the heroes of a party and returns the divine points it costs to send it out.
fn party_cost(tx: &Transaction, uid: i64, party: &WarGamePartyData, board: &Board) -> Result<i32> {
    let heroes: Vec<i64> = members(party).collect();
    if heroes.is_empty() {
        return Err(GameError::UnknownWarParty.into());
    }
    if heroes.iter().collect::<HashSet<_>>().len() != heroes.len() {
        return Err(GameError::RepeatedBattleHero.into());
    }
    let mut cost = if party.demi_god_slot_idx > 0 { DEMIGOD_COST } else { 0 };
    for idx in heroes {
        let sql = "SELECT hero_table_id FROM heroes WHERE uid = ?1 AND hero_idx = ?2";
        let id: Option<i32> = tx.query_row(sql, params![uid, idx], |r| r.get(0)).optional()?;
        let id = id.ok_or(GameError::UnknownHero)?;
        if id == PROTAGONIST {
            return Err(GameError::WrongWarHero.into());
        }
        if board.heroes.iter().any(|h| h.hero_idx == idx && h.respawn_turn > board.turn()) {
            return Err(GameError::WarHeroResting.into());
        }
        cost += growth_tables().hero(id).map_or(0, |h| h.cost());
    }
    Ok(cost.max(MIN_PARTY_COST))
}

fn pay_points(board: &mut Board, cost: i32) -> Result<(), GameError> {
    let left = i32::from(board.play.player_divine_point) - cost;
    if left < 0 {
        return Err(GameError::NotEnoughDivinePoints);
    }
    board.play.player_divine_point = points(left);
    Ok(())
}

fn use_divinity(board: &mut Board, id: u16) -> Result<WarGameDivinityData, GameError> {
    let (cost, cooldown, _) = *mode_tables().war_divinities.get(&id).ok_or(GameError::UnknownDivinity)?;
    let turn = board.turn();
    let last = board.divinities.iter().find(|d| d.divinity_table_id == id).map(|d| d.used_turn);
    if last.is_some_and(|last| turn.saturating_sub(last) < cooldown) {
        return Err(GameError::DivinityCooldown);
    }
    pay_points(board, cost)?;
    let used = WarGameDivinityData { divinity_table_id: id, used_turn: turn };
    board.divinities.retain(|d| d.divinity_table_id != id);
    board.divinities.push(used.clone());
    Ok(used)
}

impl NormalizedStore {
    /// Starts a war or continues the running one. Returns the cleared regions.
    /// `give_up` throws the running one away.
    pub fn start_war(&self, account_id: &str, id: u8, difficulty: u8, give_up: bool) -> Result<Vec<WarGameRegionData>> {
        self.change(account_id, |tx, uid| {
            mode_tables().war(id, difficulty).ok_or(GameError::UnknownWar)?;
            let record = load_record(tx, uid, id)?;
            let open = match difficulty {
                1 => true,
                2 => record.is_clear_difficulty1 == 1,
                _ => record.is_clear_difficulty2 == 1,
            };
            if !open {
                return Err(GameError::WarRegionClosed.into());
            }
            let running = load_war(tx, uid)?;
            if give_up || (running.war, running.difficulty) != (id, difficulty) {
                leave_war(tx, uid)?;
            }
            if give_up {
                return Ok(Vec::new());
            }
            let sql = "UPDATE accounts SET war_id = ?1, war_difficulty = ?2 WHERE uid = ?3";
            tx.execute(sql, params![id, difficulty, uid])?;
            let mut regions: Vec<_> = Run::load(tx, uid, id)?.cleared.into_iter().collect();
            regions.sort();
            Ok(regions.into_iter().map(|region_table_id| WarGameRegionData { region_table_id, is_clear: 1 }).collect())
        })
    }

    /// Starts a region or continues it where it stopped. `give_up` starts it over.
    pub fn select_region(&self, account_id: &str, war: u8, id: u8, give_up: bool) -> Result<Board> {
        self.change(account_id, |tx, uid| {
            let run = Run::load(tx, uid, war)?;
            let region = run.war.region(id).ok_or(GameError::UnknownWarRegion)?;
            if run.region == id && !give_up {
                if let Some(board) = load_board(tx, uid)? {
                    return Ok(board);
                }
            }
            run.require_open(tx, uid, region)?;
            leave_region(tx, uid)?;
            let mut board = Board::new(run.war, region, run.bonus());
            save_board(tx, uid, &mut board)?;
            tx.execute("UPDATE accounts SET war_region = ?1 WHERE uid = ?2", params![id, uid])?;
            Ok(board)
        })
    }

    /// Something the player did between battles: a power (`divinity`, 0 for none), a new party, or only an upload.
    pub fn update_board(
        &self,
        account_id: &str,
        war: u8,
        divinity: u16,
        party: Option<WarGamePartyData>,
        save: Option<Box<WarGameAllSaveData>>,
    ) -> Result<(Board, Option<WarGameDivinityData>)> {
        self.change(account_id, |tx, uid| {
            let mut board = Run::load(tx, uid, war)?.board(tx, uid)?;
            board.merge(save);
            let used = if divinity == 0 { None } else { Some(use_divinity(&mut board, divinity)?) };
            match party {
                None => {}
                Some(party) if used.is_none() => {
                    let cost = party_cost(tx, uid, &party, &board)?;
                    pay_points(&mut board, cost)?;
                    board.put_party(party);
                }
                // The party the power is used on. It stands on the board and is paid.
                Some(mut party) => {
                    if mode_tables().war_divinities[&divinity].2 {
                        party.party_position_node_id = 0;
                    }
                    if board.parties.iter().any(|p| p.party_idx == party.party_idx) {
                        board.put_party(party);
                    }
                }
            }
            save_board(tx, uid, &mut board)?;
            Ok((board, used))
        })
    }

    pub fn change_turn(
        &self,
        account_id: &str,
        war: u8,
        state: PlayState,
        plan: Option<Box<WarGameEnemyTurnData>>,
        save: Option<Box<WarGameAllSaveData>>,
    ) -> Result<Turn> {
        self.change(account_id, |tx, uid| {
            let run = Run::load(tx, uid, war)?;
            let mut board = run.board(tx, uid)?;
            board.merge(save);
            let end = match state {
                PlayState::Playing => {
                    let regen = run.regen(&board);
                    board.next_phase(plan, regen);
                    save_board(tx, uid, &mut board)?;
                    None
                }
                PlayState::Defeat => {
                    leave_region(tx, uid)?;
                    Some(lost())
                }
                PlayState::Victory => Some(win_region(tx, uid, &run)?),
            };
            Ok(Turn { board, end })
        })
    }

    pub fn start_war_battle(
        &self,
        account_id: &str,
        war: u8,
        node: u8,
        party: Option<WarGamePartyData>,
        save: Option<Box<WarGameAllSaveData>>,
    ) -> Result<(i64, Board)> {
        self.change(account_id, |tx, uid| {
            let mut board = Run::load(tx, uid, war)?.board(tx, uid)?;
            board.merge(save);
            let party = party.ok_or(GameError::UnknownWarParty)?;
            let heroes: Vec<i64> = members(&party).collect();
            let mut owned = tx.prepare("SELECT 1 FROM heroes WHERE uid = ?1 AND hero_idx = ?2")?;
            for idx in &heroes {
                if !owned.exists([uid, *idx])? {
                    return Err(GameError::UnknownHero.into());
                }
            }
            if heroes.is_empty() {
                return Err(GameError::UnknownWarParty.into());
            }
            if heroes.iter().collect::<HashSet<_>>().len() != heroes.len() {
                return Err(GameError::RepeatedBattleHero.into());
            }
            save_board(tx, uid, &mut board)?;
            Ok((start_battle(tx, uid, BattleKind::Wargame, node.into(), 0, &heroes)?, board))
        })
    }

    /// A boss that falls in battle ends the region here: the client sends nothing more.
    pub fn end_war_battle(
        &self,
        account_id: &str,
        key: i64,
        boss_hp: i32,
        party: Option<WarGamePartyData>,
        enemy: Option<WarGameEnemyPartyData>,
        plan: Option<Box<WarGameEnemyTurnData>>,
    ) -> Result<Turn> {
        self.change(account_id, |tx, uid| {
            finish_battle(tx, uid, key, BattleKind::Wargame)?;
            let war = load_war(tx, uid)?.war;
            let run = Run::load(tx, uid, war)?;
            let mut board = run.board(tx, uid)?;
            board.play.enemy_boss_hp = boss_hp.max(0);
            party.into_iter().for_each(|party| board.put_party(party));
            enemy.into_iter().for_each(|enemy| board.put_enemy(enemy));
            if !board.is_player_phase() {
                board.enemy_moves(plan);
            }
            save_board(tx, uid, &mut board)?;
            let end = if boss_hp <= 0 { Some(win_region(tx, uid, &run)?) } else { None };
            Ok(Turn { board, end })
        })
    }

    /// Pays every reward up to `level`.
    pub fn claim_war(&self, account_id: &str, war: u8, level: u16) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let rewards = &mode_tables().war_rewards;
            if !mode_tables().wars.iter().any(|w| w.id == war) {
                return Err(GameError::UnknownWar.into());
            }
            let record = load_record(tx, uid, war)?;
            let (paid, wanted) = (usize::from(record.progress_reward_level), usize::from(level));
            if wanted > rewards.len() {
                return Err(GameError::WarLevelMax.into());
            }
            if wanted <= paid {
                return Err(GameError::WrongWarLevel.into());
            }
            if record.progress_exp < rewards[wanted - 1].0 {
                return Err(GameError::MissingWarExp.into());
            }
            let sql = "UPDATE war_records SET reward_level = ?1 WHERE uid = ?2 AND war_id = ?3";
            tx.execute(sql, params![level, uid, war])?;
            ledger::grant(tx, uid, &crate::mission_tables::goods(rewards[paid..wanted].iter().map(|r| &r.1)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{WarGameEnemySimulationData, WarGameHeroSlotData, WarGamePlayNodeSaveData};
    use crate::stage_tables::stage_tables;
    use crate::storage::test_support::*;

    fn list<T>(rows: impl IntoIterator<Item = T>) -> List<T> {
        Some(rows.into_iter().map(|row| Some(Box::new(row))).collect())
    }

    /// A save that has reached the war.
    fn fixture() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        protagonist(&s);
        clear(&s, 72);
        (dir, s)
    }

    fn clear(s: &NormalizedStore, stage: i32) {
        set(
            s,
            &format!(
                "INSERT OR REPLACE INTO stage_clears (uid, stage_id, goals, clear_count) SELECT uid, {stage}, 1, 1 FROM accounts"
            ),
        );
    }

    fn party(idx: i8, node: u8, heroes: &[i64], hp: i32) -> WarGamePartyData {
        WarGamePartyData {
            party_idx: idx,
            party_position_node_id: node,
            hero_cur_hps: Some(vec![hp; heroes.len()]),
            hero_slot_datas: list(heroes.iter().map(|h| WarGameHeroSlotData { hero_idx: *h, position_idx: 1 })),
            ..Default::default()
        }
    }

    fn enemy(idx: i8, node: u8, hp: i32) -> WarGameEnemyPartyData {
        WarGameEnemyPartyData {
            enemy_party_idx: idx,
            enemy_party_position_node_id: node,
            monster_cur_hps: Some(vec![hp, 0]),
            ..Default::default()
        }
    }

    fn plan(actions: &[(u8, i8)]) -> Option<Box<WarGameEnemyTurnData>> {
        let actions = actions.iter().map(|&(kind, value)| WarGameEnemySimulationData { r#type: kind, value });
        Some(Box::new(WarGameEnemyTurnData { card_table_id: 10101, war_game_enemy_simulation_datas: list(actions) }))
    }

    fn actions(turn: &Option<Box<WarGameEnemyTurnData>>) -> Vec<(u8, i8)> {
        let rows = turn.iter().flat_map(|t| t.war_game_enemy_simulation_datas.iter().flatten().flatten());
        rows.map(|a| (a.r#type, a.value)).collect()
    }

    fn play_on(s: &NormalizedStore, plan: Option<Box<WarGameEnemyTurnData>>) -> Board {
        let turn = s.change_turn(ACC, 1, PlayState::Playing, plan, None).unwrap();
        assert!(turn.end.is_none());
        turn.board
    }

    fn win(s: &NormalizedStore, region: u8) -> WarGameEndRewardData {
        s.select_region(ACC, 1, region, false).unwrap();
        s.change_turn(ACC, 1, PlayState::Victory, None, None).unwrap().end.unwrap()
    }

    #[test]
    fn a_new_region_starts_with_the_numbers_of_the_tables() {
        let (_dir, s) = fixture();
        assert_eq!(refusal(s.select_region(ACC, 1, 1, false)), GameError::WarNotStarted);
        assert_eq!(refusal(s.start_war(ACC, 2, 1, false)), GameError::UnknownWar);
        assert_eq!(refusal(s.start_war(ACC, 1, 2, false)), GameError::WarRegionClosed);
        assert!(s.start_war(ACC, 1, 1, false).unwrap().is_empty());
        assert_eq!(refusal(s.change_turn(ACC, 1, PlayState::Playing, None, None)), GameError::WarRegionNotPlaying);
        assert_eq!(refusal(s.select_region(ACC, 1, 99, false)), GameError::UnknownWarRegion);
        assert_eq!(refusal(s.select_region(ACC, 1, 4, false)), GameError::WarRegionClosed);
        let play = s.select_region(ACC, 1, 1, false).unwrap().play;
        assert_eq!((play.now_phase_count, play.player_divine_point, play.player_hp), (1, 15, 60));
        assert_eq!((play.enemy_boss_hp, play.random_used_count), (31_226, 0));
        assert!((1..=i64::from(i32::MAX)).contains(&play.random_seed));
        let war = s.load_account_bundle(ACC).unwrap().war;
        assert_eq!((war.war, war.difficulty, war.region), (1, 1, 1));
    }

    #[test]
    fn regions_need_the_story_and_a_neighbour() {
        let (_dir, s) = fixture();
        set(&s, "DELETE FROM stage_clears");
        s.start_war(ACC, 1, 1, false).unwrap();
        assert_eq!(refusal(s.select_region(ACC, 1, 1, false)), GameError::WarRegionClosed);
        clear(&s, 72);
        assert_eq!(refusal(s.start_stage(ACC, 73, &[])), GameError::StageClosed);
        let end = win(&s, 1);
        assert_eq!((end.is_clear_region, end.is_clear_war_game, end.add_progress_exp), (true, false, 40));
        assert_eq!(end.clear_reward_event_i_ds, Some(vec![73]));
        // The region opens stage 73, and that one region 4.
        assert_eq!(refusal(s.select_region(ACC, 1, 4, false)), GameError::WarRegionClosed);
        let key = s.start_stage(ACC, 73, &[]).unwrap();
        s.end_stage(ACC, key, &stage_tables().stages[&73].goal).unwrap();
        assert_eq!(refusal(s.select_region(ACC, 1, 1, false)), GameError::WarRegionCleared);
        assert_eq!(refusal(s.select_region(ACC, 1, 2, false)), GameError::WarRegionClosed);
        // 12 more points at the start from region 1.
        assert_eq!(s.select_region(ACC, 1, 4, false).unwrap().play.player_divine_point, 27);
        assert_eq!(s.start_war(ACC, 1, 1, false).unwrap()[0].region_table_id, 1);
    }

    #[test]
    fn phases_go_from_player_to_enemy_and_back() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        let first = s.select_region(ACC, 1, 1, false).unwrap().play;
        // The second time stands for a client that lost the answer.
        for _ in 0..2 {
            let enemy = play_on(&s, plan(&[(1, 0), (2, 7), (3, 8), (5, 1)])).play;
            assert_eq!((enemy.now_phase_count, enemy.random_seed), (2, first.random_seed));
            assert_eq!(actions(&enemy.cur_enemy_used_required_turn_data), [(1, 0), (2, 7), (3, 8)]);
        }
        let next = play_on(&s, None).play;
        assert_eq!((next.now_phase_count, next.player_divine_point), (3, 30));
        assert_eq!(actions(&next.pre_enemy_announce_turn_data), [(1, 0), (2, 7), (3, 8)]);
        assert!(next.cur_enemy_turn_data.is_none() && next.cur_enemy_used_required_turn_data.is_none());
        // A card without arrivals is not told again.
        play_on(&s, plan(&[(1, 0), (3, 8)]));
        assert!(play_on(&s, None).play.pre_enemy_announce_turn_data.is_none());
        // An enemy without a plan does not stop the game, and points never pass the limit of the client.
        for phase in 6..=15 {
            assert_eq!(play_on(&s, None).play.now_phase_count, phase);
        }
        assert_eq!(s.select_region(ACC, 1, 1, false).unwrap().play.player_divine_point, 99);
    }

    #[test]
    fn effects_bring_more_points() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        set(&s, "INSERT INTO war_regions SELECT uid, 2 FROM accounts");
        let state = WarGamePlayNodeSaveData {
            player_divine_point: 4,
            player_hp: 33,
            enemy_boss_hp: 500,
            random_used_count: 6,
            player_buff_datas: list([WarGameBuffEffectData { effect_table_id: 112, end_turn: 9 }]),
            ..Default::default()
        };
        let save = WarGameAllSaveData { war_game_play_node_save_data: list([state]), ..Default::default() };
        let play = s.change_turn(ACC, 1, PlayState::Playing, None, Some(Box::new(save))).unwrap().board.play;
        assert_eq!((play.player_hp, play.enemy_boss_hp, play.random_used_count), (33, 500, 6));
        let play = play_on(&s, None).play;
        // 15 each turn, 3 for region 2 and 10 for the effect.
        assert_eq!((play.player_divine_point, play.random_used_count), (4 + 15 + 3 + 10, 0));
    }

    #[test]
    fn a_party_costs_points_and_its_heroes_rest_after_a_defeat() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let (a, b) = (hero(&s, 2, 1, 3), hero(&s, 7, 1, 3));
        let send = |p: WarGamePartyData| s.update_board(ACC, 1, 0, Some(p), None).map(|r| r.0);
        assert_eq!(refusal(send(party(1, 5, &[], 9))), GameError::UnknownWarParty);
        assert_eq!(refusal(send(party(1, 5, &[a, a], 9))), GameError::RepeatedBattleHero);
        assert_eq!(refusal(send(party(1, 5, &[a, 999], 9))), GameError::UnknownHero);
        assert_eq!(refusal(send(party(1, 5, &[protagonist(&s)], 9))), GameError::WrongWarHero);
        // Never less than 8.
        assert_eq!(send(party(1, 5, &[a], 9)).unwrap().play.player_divine_point, 7);
        assert_eq!(refusal(send(party(2, 6, &[b], 9))), GameError::NotEnoughDivinePoints);

        let (key, _) = s.start_war_battle(ACC, 1, 7, Some(party(1, 7, &[a], 9)), None).unwrap();
        let board =
            s.end_war_battle(ACC, key, 31_226, Some(party(1, 7, &[a], 0)), Some(enemy(3, 7, 50)), None).unwrap().board;
        assert!(board.parties.is_empty());
        assert_eq!((board.heroes[0].respawn_turn, board.enemies.len()), (4, 1));
        assert_eq!(refusal(s.end_war_battle(ACC, key, 0, None, None, None)), GameError::UnknownBattle);
        play_on(&s, None);
        play_on(&s, None);
        play_on(&s, None);
        assert_eq!(refusal(send(party(1, 5, &[a], 9))), GameError::WarHeroResting);
        send(party(1, 5, &[b], 9)).unwrap();
        for _ in 0..4 {
            play_on(&s, None);
        }
        assert_eq!(send(party(2, 5, &[a], 9)).unwrap().parties.len(), 2);
    }

    #[test]
    fn a_hero_stands_in_one_party_only() {
        let mut board = Board::default();
        board.play.now_phase_count = 1;
        board.put_party(party(1, 5, &[10, 11], 9));
        board.put_party(party(2, 6, &[12], 9));
        // Party 1 went home without a word and its hero is back in a new one.
        board.put_party(party(3, 7, &[11, 13], 9));
        let ids = |b: &Board| b.parties.iter().map(|p| p.party_idx).collect::<Vec<_>>();
        assert_eq!(ids(&board), [2, 3]);
        let mut corrupted = party(3, 7, &[11, 13], 9);
        corrupted.pollution_level = 100;
        board.put_party(corrupted);
        assert_eq!((ids(&board), board.heroes.len()), (vec![2], 2));
        assert_eq!((board.heroes[0].respawn_turn, board.heroes[0].respawn_type), (10, CORRUPTED));
        board.put_party(party(2, 0, &[12], 9));
        assert_eq!((board.parties.len(), board.heroes[2].respawn_turn), (0, 2));
        board.put_enemy(enemy(1, 4, 5));
        board.put_enemy(enemy(1, 4, 0));
        assert!(board.enemies.is_empty());
    }

    #[test]
    fn powers_cost_points_and_cool_down() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let cast = |id| s.update_board(ACC, 1, id, None, None);
        assert_eq!(refusal(cast(101)), GameError::UnknownDivinity, "belongs to the enemy");
        let (board, used) = cast(5).unwrap();
        assert_eq!((board.play.player_divine_point, used.unwrap().used_turn), (9, 1));
        assert_eq!(refusal(cast(5)), GameError::DivinityCooldown);
        assert_eq!(refusal(cast(6)), GameError::NotEnoughDivinePoints);
        for _ in 0..2 {
            play_on(&s, None);
        }
        assert_eq!(refusal(cast(5)), GameError::DivinityCooldown);
        for _ in 0..2 {
            play_on(&s, None);
        }
        assert_eq!(cast(5).unwrap().0.divinities.len(), 1);
    }

    #[test]
    fn parties_are_ready_again_in_the_next_turn() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let a = hero(&s, 2, 1, 3);
        let buffs = [(1, 2), (2, 3), (3, 0)]
            .map(|(effect_table_id, end_turn)| WarGameBuffEffectData { effect_table_id, end_turn });
        let tired =
            WarGamePartyData { move_count: 0, is_rest: 3, hero_buff_datas: list(buffs), ..party(1, 5, &[a], 9) };
        s.update_board(ACC, 1, 0, Some(tired), None).unwrap();
        let state = |board: Board| {
            let party = &board.parties[0];
            let buffs: Vec<u16> = party.hero_buff_datas.iter().flatten().flatten().map(|b| b.effect_table_id).collect();
            (party.move_count, party.is_rest, buffs)
        };
        // Not by a restart in the same turn, and not by the phase of the enemy.
        assert_eq!(state(s.select_region(ACC, 1, 1, false).unwrap()), (0, 3, vec![1, 2, 3]));
        assert_eq!(state(play_on(&s, plan(&[(4, 3)]))), (0, 3, vec![1, 2, 3]));
        assert_eq!(state(play_on(&s, None)), (1, 0, vec![2, 3]));
    }

    #[test]
    fn a_boss_that_falls_in_battle_ends_the_region() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let a = hero(&s, 2, 1, 3);
        s.update_board(ACC, 1, 0, Some(party(1, 5, &[a], 9)), None).unwrap();
        let fight = |hp| {
            let (key, _) = s.start_war_battle(ACC, 1, 2, Some(party(1, 2, &[a], 9)), None).unwrap();
            s.end_war_battle(ACC, key, hp, Some(party(1, 2, &[a], 9)), None, None).unwrap().end
        };
        // Several parties may wear it down.
        assert!(fight(100).is_none());
        assert_eq!(s.select_region(ACC, 1, 1, false).unwrap().play.enemy_boss_hp, 100);
        let end = fight(0).unwrap();
        assert_eq!(
            (end.is_clear_region, end.add_progress_exp, end.clear_reward_event_i_ds),
            (true, 40, Some(vec![73]))
        );
        assert_eq!(refusal(s.change_turn(ACC, 1, PlayState::Victory, None, None)), GameError::WarRegionNotPlaying);
    }

    #[test]
    fn a_power_is_not_paid_twice_for_its_party() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let a = hero(&s, 2, 1, 3);
        let send = |power, node| s.update_board(ACC, 1, power, Some(party(1, node, &[a], 9)), None).map(|r| r.0);
        // A party that is not on the board cannot come with a power.
        assert!(send(3, 5).unwrap().parties.is_empty());
        play_on(&s, None);
        play_on(&s, None);
        assert_eq!(send(0, 5).unwrap().play.player_divine_point, 11 + 15 - 8);
        play_on(&s, None);
        play_on(&s, None);
        let board = send(5, 6).unwrap();
        assert_eq!((board.play.player_divine_point, board.parties[0].party_position_node_id), (18 + 15 - 6, 6));
        // This one sends the party home for a turn.
        let board = send(3, 6).unwrap();
        assert_eq!((board.play.player_divine_point, board.parties.len()), (27 - 4, 0));
        assert_eq!((board.heroes[0].hero_idx, board.heroes[0].respawn_turn), (a, 4));
        assert_eq!(refusal(send(0, 5)), GameError::WarHeroResting);
        play_on(&s, None);
        play_on(&s, None);
        assert_eq!(send(0, 5).unwrap().parties.len(), 1);
    }

    #[test]
    fn a_region_goes_on_after_a_restart_even_in_the_phase_of_the_enemy() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        s.select_region(ACC, 1, 1, false).unwrap();
        let a = hero(&s, 2, 1, 3);
        s.update_board(ACC, 1, 0, Some(party(1, 5, &[a], 9)), None).unwrap();
        play_on(&s, plan(&[(3, 8), (5, 1)]));
        let (key, board) = s.start_war_battle(ACC, 1, 5, Some(party(1, 5, &[a], 9)), None).unwrap();
        assert_eq!(actions(&board.play.cur_enemy_used_required_turn_data), [(3, 8)]);
        s.end_war_battle(ACC, key, 31_226, Some(party(1, 5, &[a], 3)), None, plan(&[(2, 4)])).unwrap();

        let back = s.select_region(ACC, 1, 1, false).unwrap();
        assert_eq!((back.play.now_phase_count, back.parties[0].hero_cur_hps.clone()), (2, Some(vec![3])));
        assert_eq!(actions(&back.play.cur_enemy_used_required_turn_data), [(3, 8), (2, 4)]);
        assert_eq!(actions(&back.play.cur_enemy_turn_data), [(2, 4)]);
        // A hero who is gone takes the party along instead of stopping the game.
        set(&s, "DELETE FROM heroes WHERE hero_table_id = 2");
        assert!(s.select_region(ACC, 1, 1, false).unwrap().parties.is_empty());
        set(&s, "UPDATE war_boards SET board_json = '{'");
        assert_eq!(s.select_region(ACC, 1, 1, false).unwrap().play.now_phase_count, 1);
        play_on(&s, None);
        assert_eq!(s.select_region(ACC, 1, 1, true).unwrap().play.now_phase_count, 1, "started over");
    }

    #[test]
    fn a_defeat_closes_the_region_and_giving_up_the_war() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        win(&s, 1);
        clear(&s, 73);
        s.select_region(ACC, 1, 4, false).unwrap();
        let end = s.change_turn(ACC, 1, PlayState::Defeat, None, None).unwrap().end.unwrap();
        assert_eq!((end.is_clear_region, end.add_progress_exp), (false, 0));
        let war = s.load_account_bundle(ACC).unwrap().war;
        assert_eq!((war.region, war.records[0].progress_exp), (0, 40));
        assert_eq!(s.start_war(ACC, 1, 1, false).unwrap().len(), 1);
        assert!(s.start_war(ACC, 1, 1, true).unwrap().is_empty());
        assert_eq!(s.load_account_bundle(ACC).unwrap().war.war, 0);
        assert!(s.start_war(ACC, 1, 1, false).unwrap().is_empty());
    }

    #[test]
    fn the_last_region_ends_the_war_and_opens_the_next_difficulty() {
        let (_dir, s) = fixture();
        s.start_war(ACC, 1, 1, false).unwrap();
        win(&s, 1);
        for stage in [73, 75, 76] {
            clear(&s, stage);
        }
        for region in [4, 6] {
            win(&s, region);
        }
        let end = win(&s, 10);
        assert!(end.is_clear_war_game && end.add_progress_exp == 200);
        // 2 items for the war on top of those for the region.
        assert!(count_of(&s, 315) >= 2);
        let war = s.load_account_bundle(ACC).unwrap().war;
        assert_eq!((war.war, war.records[0].is_clear_difficulty1, war.records[0].progress_exp), (0, 1, 440));
        assert!(s.start_war(ACC, 1, 2, false).unwrap().is_empty());
        assert_eq!(refusal(s.start_war(ACC, 1, 3, false)), GameError::WarRegionClosed);
        // A second victory leaves the stars of the stages alone.
        assert_eq!(win(&s, 1).clear_reward_event_i_ds, Some(vec![]));
        let goals = |id: i32| {
            s.load_stage_events(ACC)
                .unwrap()
                .iter()
                .find(|e| e.stage_event_table_id == id)
                .map(|e| e.complete_basic_goal)
        };
        assert_eq!([73, 74, 77].map(goals), [Some(1), Some(0), Some(0)]);
    }

    #[test]
    fn experience_opens_rewards_that_are_paid_together() {
        let (_dir, s) = fixture();
        let claim = |level| s.claim_war(ACC, 1, level);
        assert_eq!(refusal(claim(1)), GameError::MissingWarExp);
        s.start_war(ACC, 1, 1, false).unwrap();
        win(&s, 1);
        assert_eq!(refusal(s.claim_war(ACC, 2, 1)), GameError::UnknownWar);
        assert_eq!(claim(1).unwrap().items[0].changed_count, 500);
        assert_eq!([0, 1].map(|n| refusal(claim(n))), [GameError::WrongWarLevel; 2]);
        assert_eq!(refusal(claim(99)), GameError::WarLevelMax);
        set(&s, "UPDATE war_records SET exp = 2147483600");
        set(&s, "DELETE FROM war_regions");
        win(&s, 1);
        assert!(claim(98).unwrap().items.len() > 5);
        assert_eq!(s.load_account_bundle(ACC).unwrap().war.records[0].progress_reward_level, 98);
    }
}
