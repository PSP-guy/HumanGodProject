//! Thread-safe normalized SQLite store (`NormalizedStore`) with WAL mode.

pub mod attendance_ops;
pub mod backstory_ops;
pub mod backup;
pub mod battle_state;
pub mod boss_ops;
pub mod chat_ops;
pub mod crack_ops;
pub mod defence_ops;
pub mod dungeon_ops;
pub mod economy_ops;
pub mod edit_ops;
pub mod event_ops;
pub mod gacha_ops;
pub mod gear_ops;
mod goals;
pub mod growth_edit;
pub mod growth_ops;
pub mod harvest_ops;
pub mod hero_ops;
pub mod item_ops;
pub mod ledger;
pub mod live_edit;
pub mod look_ops;
pub mod mail_ops;
pub mod minigame_ops;
pub mod mission_ops;
pub mod mod_ops;
pub mod party_ops;
pub mod pass_ops;
pub mod quick_edit;
pub mod reward_ops;
pub mod schema;
#[cfg(test)]
mod settlement_tests;
pub mod shop_ops;
pub mod stage_ops;
#[cfg(test)]
mod test_support;
pub mod ticket_ops;
pub mod training_ops;
pub mod trait_ops;
pub mod tribute_ops;
pub mod tutorial_ops;
pub mod wargame_ops;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};

use backstory_ops::StoryState;
use backup::BackupKind;
use gacha_ops::GachaState;
use minigame_ops::MiniGameState;
use mission_ops::MissionState;
use shop_ops::ShopState;
use stage_ops::StageState;
use wargame_ops::WarState;

use crate::dto::{HeroData, HeroPartyData, HeroSkinData, InheritanceData, ItemData};
use crate::game_tables::PROTAGONIST;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct AccountRecord {
    pub uid: i64,
    pub account_id: String,
    pub nickname: String,
    pub ser_name: String,
    pub user_tag: String,
    pub faith_lv: u16,
    pub faith_exp: i32,
    pub gold: i64,
    pub cash: i32,
    pub cash_free: i32,
    pub active_party_id: u8,
    pub lobby_hero_idx: i64,
    pub lobby_bg_id: i32,
    /// False until the prologue and the name entry are done.
    pub registered: bool,
    /// 100 when the tutorial is finished.
    pub tutorial_step: u8,
    pub tutorial_step_bit: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub trait_point: i32,
    /// Table id of the last hero who got oil, and when.
    pub oil: (i32, i64),
    pub gear_expand: u8,
    pub hero_expand: u8,
    pub god_roads: [u8; 5],
    /// A rolled option that waits for a decision: equipment, stat and value.
    pub new_option: (i64, u16, u16),
    /// A rolled demigod skill that waits for a decision: hero, skill and level.
    pub new_demigod_skill: (i64, i32, u8),
}

#[derive(Debug, Clone, Default)]
pub struct AccountBundle {
    pub account: AccountRecord,
    pub heroes: Vec<HeroData>,
    pub skins: Vec<HeroSkinData>,
    pub parties: Vec<HeroPartyData>,
    pub items: Vec<ItemData>,
    pub weapons: Vec<OwnedWeapon>,
    pub shop: ShopState,
    pub stages: StageState,
    pub gacha: GachaState,
    pub missions: MissionState,
    pub story: StoryState,
    pub mini_games: MiniGameState,
    pub war: WarState,
}

#[derive(Debug, Clone, Default)]
pub struct OwnedWeapon {
    pub data: InheritanceData,
    /// 0 when nobody wears it.
    pub hero_idx: i64,
}

pub fn now_ms() -> i64 {
    #[cfg(test)]
    if let Some(now) = test_support::CLOCK.get() {
        return now;
    }
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(1_700_000_000_000)
}

/// Numbers of a save, forced into the range of the protocol.
fn byte(r: &Row, column: usize) -> rusqlite::Result<u8> {
    Ok(r.get::<_, i64>(column)?.clamp(0, u8::MAX.into()) as u8)
}

fn word(r: &Row, column: usize) -> rusqlite::Result<u16> {
    Ok(r.get::<_, i64>(column)?.clamp(0, u16::MAX.into()) as u16)
}

/// A skipped mandatory write must abort the whole settlement, even if SQLite returned success.
fn write_one(tx: &Transaction, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<()> {
    match tx.execute(sql, params)? {
        1 => Ok(()),
        rows => Err(rusqlite::Error::StatementChangedRows(rows)),
    }
}

pub struct NormalizedStore {
    db_path: PathBuf,
    schema_ready: Mutex<bool>,
}

impl NormalizedStore {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let store = Self { db_path: db_path.as_ref().to_path_buf(), schema_ready: Mutex::new(false) };
        store.ensure_schema()?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn ensure_schema(&self) -> Result<()> {
        let mut guard = self.schema_ready.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard && self.db_path.try_exists()? {
            anyhow::ensure!(fs::metadata(&self.db_path)?.len() > 0, "存档已被清空，请关闭程序后检查备份");
            return Ok(());
        }
        if let Some(parent) = self.db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Only recreate a wiped database if no backups, side files or interrupted recovery remain.
        backup::check_before_open(&self.db_path)?;
        self.apply_schema()?;
        *guard = true;
        Ok(())
    }

    fn apply_schema(&self) -> Result<()> {
        let mut conn = Connection::open(&self.db_path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        if schema::needs_upgrade(&conn)? {
            backup::save_copy(&conn, &self.backup_dir(), BackupKind::BeforeUpgrade)?;
        }
        schema::apply(&mut conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Ok(())
    }

    pub fn connect(&self) -> Result<Connection> {
        self.ensure_schema()?;
        let mut conn = Connection::open_with_flags(&self.db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Take the write lock up front: a read upgraded later can fail even with a busy timeout.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        #[cfg(test)]
        settlement_tests::watch(&mut conn)?;
        Ok(conn)
    }

    /// Runs one change of the account in a transaction. An error undoes all of it.
    pub(crate) fn change<T>(&self, account_id: &str, work: impl FnOnce(&Transaction, i64) -> Result<T>) -> Result<T> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let done = work(&tx, uid)?;
        tx.commit()?;
        Ok(done)
    }

    pub fn get_or_create_account(&self, account_id: &str, default_nick: &str) -> Result<AccountRecord> {
        let mut conn = self.connect()?;
        if let Some(acc) = Self::load_account_row(&conn, account_id)? {
            return Ok(acc);
        }
        let ts = now_ms();
        let tx = conn.transaction()?;
        // The client keeps the watched story scenes on this computer, in a folder named after the uid. A new save must
        // not find those of an older one, so the uid comes from the clock.
        tx.execute(
            "INSERT INTO accounts (uid, account_id, nickname, created_at_ms, updated_at_ms)
             SELECT MAX(?3 / 1000, IFNULL((SELECT seq FROM sqlite_sequence WHERE name = 'accounts'), 0) + 1),
                    ?1, ?2, ?3, ?3",
            params![account_id, default_nick, ts],
        )?;
        let uid = tx.last_insert_rowid();
        // Seed Protagonist (HeroTableId = 1) + Default Party 1
        tx.execute(
            "INSERT INTO heroes (uid, hero_table_id, lv, exp, rarity_level) VALUES (?1, 1, 1, 0, 1)",
            params![uid],
        )?;
        let hero_idx = tx.last_insert_rowid();
        tx.execute("INSERT INTO parties (uid, party_id) VALUES (?1, 1)", [uid])?;
        tx.execute("INSERT INTO party_heroes VALUES (?1, 1, 0, ?2, 1)", [uid, hero_idx])?;
        tx.execute(
            "UPDATE accounts SET lobby_hero_idx = ?1, active_party_id = 1 WHERE uid = ?2",
            params![hero_idx, uid],
        )?;
        tx.commit()?;
        Self::load_account_row(&conn, account_id)?.ok_or_else(|| anyhow::anyhow!("account vanished after insert"))
    }

    fn load_account_row(conn: &Connection, account_id: &str) -> Result<Option<AccountRecord>> {
        let row = conn
            .query_row(
                "SELECT uid, account_id, nickname, ser_name, user_tag, faith_lv, faith_exp,
                        gold, cash, cash_free, active_party_id, lobby_hero_idx, lobby_bg_id,
                        created_at_ms, updated_at_ms, registered, tutorial_step, tutorial_step_bit,
                        trait_point, oil_hero_id, oil_at_ms, gear_expand, hero_expand,
                        god_road1, god_road2, god_road3, god_road4, god_road5,
                        new_option_gear, new_option_id, new_option_value,
                        new_demigod_hero, new_demigod_skill, new_demigod_skill_lv
                 FROM accounts WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok(AccountRecord {
                        uid: r.get(0)?,
                        account_id: r.get(1)?,
                        nickname: r.get(2)?,
                        ser_name: r.get(3)?,
                        user_tag: r.get(4)?,
                        faith_lv: r.get::<_, i64>(5)?.clamp(1, u16::MAX as i64) as u16,
                        faith_exp: r.get(6)?,
                        gold: r.get(7)?,
                        cash: r.get(8)?,
                        cash_free: r.get(9)?,
                        active_party_id: r.get::<_, i64>(10)?.clamp(1, u8::MAX as i64) as u8,
                        lobby_hero_idx: r.get(11)?,
                        lobby_bg_id: r.get(12)?,
                        created_at_ms: r.get(13)?,
                        updated_at_ms: r.get(14)?,
                        registered: r.get(15)?,
                        tutorial_step: r.get::<_, i64>(16)?.clamp(0, u8::MAX as i64) as u8,
                        tutorial_step_bit: r.get(17)?,
                        trait_point: r.get(18)?,
                        oil: (r.get(19)?, r.get(20)?),
                        gear_expand: byte(r, 21)?,
                        hero_expand: byte(r, 22)?,
                        god_roads: [byte(r, 23)?, byte(r, 24)?, byte(r, 25)?, byte(r, 26)?, byte(r, 27)?],
                        new_option: (r.get(28)?, word(r, 29)?, word(r, 30)?),
                        new_demigod_skill: (r.get(31)?, r.get(32)?, byte(r, 33)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn load_account_bundle(&self, account_id: &str) -> Result<AccountBundle> {
        let account = self.get_or_create_account(account_id, "Commander")?;
        let conn = self.connect()?;
        let uid = account.uid;

        let heroes = hero_ops::load_heroes(&conn, uid, None)?;

        let mut stmt = conn.prepare("SELECT hero_idx, skin_table_id, is_equip FROM hero_skins WHERE uid = ?1")?;
        let skins = stmt
            .query_map(params![uid], |r| {
                Ok(HeroSkinData {
                    hero_idx: r.get(0)?,
                    skin_table_id: r.get::<_, i64>(1)?.clamp(0, u16::MAX as i64) as u16,
                    is_equip: r.get::<_, i64>(2)?.clamp(0, 1) as u8,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let parties = party_ops::load_parties(&conn, uid)?;

        let mut stmt = conn.prepare(
            "SELECT item_idx, item_table_id, count FROM items WHERE uid = ?1 AND count > 0 ORDER BY item_idx ASC",
        )?;
        let items = stmt
            .query_map(params![uid], |r| {
                Ok(ItemData { item_idx: r.get(0)?, item_table_id: r.get(1)?, count: r.get(2)? })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let weapons = gear_ops::load_gear(&conn, uid, None)?;
        let shop = self.load_shop_state(account_id)?;
        let stages = self.change(account_id, stage_ops::load_stage_state)?;
        let gacha = self.change(account_id, |tx, uid| gacha_ops::load_gacha(tx, uid, now_ms()))?;
        let missions = self.change(account_id, |tx, uid| mission_ops::load_missions(tx, uid, now_ms()))?;
        let story = backstory_ops::load_story(&conn, uid, now_ms())?;
        let mini_games = minigame_ops::load_mini_games(&conn, uid, now_ms())?;
        let war = wargame_ops::load_war(&conn, uid)?;
        Ok(AccountBundle {
            account,
            heroes,
            skins,
            parties,
            items,
            weapons,
            shop,
            stages,
            gacha,
            missions,
            story,
            mini_games,
            war,
        })
    }

    /// Bundle for login. A save without the protagonist cannot enter the lobby, so that hero is
    /// added back first; the second value tells whether it was missing. The day counts for the attendance.
    pub fn load_login_bundle(&self, account_id: &str) -> Result<(AccountBundle, bool)> {
        let account = self.get_or_create_account(account_id, "Commander")?;
        let added = self.connect()?.execute(
            "INSERT OR IGNORE INTO heroes (uid, hero_table_id, rarity_level) VALUES (?1, ?2, 1)",
            params![account.uid, PROTAGONIST],
        )?;
        self.visit(account_id)?;
        Ok((self.load_account_bundle(account_id)?, added > 0))
    }

    /// Finishes the name entry. Repeating it only changes the name.
    /// Grants the official `StartPackID = 4` instant contract tickets (`311..=315`, 1 each) once on first registration
    /// so the tutorial gacha detail screen (`Panel_Gacha_Detail.UpdateContractData`) enables `Ticket_Btn` (tutorial 308/4).
    pub fn register_account(&self, account_id: &str, name: &str, ser_name: &str) -> Result<()> {
        const START_PACK_TICKETS: [i32; 5] = [311, 312, 313, 314, 315];
        let account = self.get_or_create_account(account_id, name)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let was_registered: bool =
            tx.query_row("SELECT registered != 0 FROM accounts WHERE uid = ?1", [account.uid], |r| r.get(0))?;
        tx.execute(
            "UPDATE accounts SET registered = 1, nickname = ?1, ser_name = ?2, updated_at_ms = ?3,
                 tutorial_step = MAX(tutorial_step, ?4) WHERE uid = ?5",
            params![name, ser_name, now_ms(), tutorial_ops::NAMED, account.uid],
        )?;
        if !was_registered {
            let tickets: Vec<_> =
                START_PACK_TICKETS.into_iter().map(|id| ledger::Good::Item { id, count: 1 }).collect();
            ledger::grant(&tx, account.uid, &tickets)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_nickname(&self, account_id: &str, new_nick: &str) -> Result<()> {
        let conn = self.connect()?;
        let ts = now_ms();
        conn.execute(
            "UPDATE accounts SET nickname = ?1, updated_at_ms = ?2 WHERE account_id = ?3",
            params![new_nick, ts, account_id],
        )?;
        Ok(())
    }

    pub fn update_lobby_bg(&self, account_id: &str, bg_id: i32) -> Result<()> {
        let conn = self.connect()?;
        let ts = now_ms();
        conn.execute(
            "UPDATE accounts SET lobby_bg_id = ?1, updated_at_ms = ?2 WHERE account_id = ?3",
            params![bg_id, ts, account_id],
        )?;
        Ok(())
    }
}
