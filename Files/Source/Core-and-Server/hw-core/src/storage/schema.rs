//! Normalized relational SQLite schema for Horizon Walker PS (Rust Fresh Architecture).
//! Zero `extra_json` bloat: every gameplay subsystem has its own typed table and foreign keys.

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::gacha_tables::gacha_tables;
use crate::game_tables::tables;
use crate::item_tables::item_tables;
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::learn_traits;
use crate::storage::tutorial_ops::NAMED;

/// Stored in `PRAGMA user_version`. Raise it with every change to an existing table and migrate old saves.
pub const SCHEMA_VERSION: i64 = 17;

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// True for a save written by an older program. An empty file is new, not old.
pub fn needs_upgrade(conn: &Connection) -> Result<bool> {
    let has_accounts = conn.prepare("SELECT 1 FROM sqlite_master WHERE name = 'accounts'")?.exists([])?;
    Ok(has_accounts && version(conn)? < SCHEMA_VERSION)
}

/// Creates missing tables and upgrades an older save, all in one transaction.
pub fn apply(conn: &mut Connection) -> Result<()> {
    // Rebuilding a table must not touch the rows that point at it. This has no effect inside a transaction.
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let old = needs_upgrade(conn)?;
    if !old && version(conn)? == SCHEMA_VERSION {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(&heroes_sql("heroes"))?;
    tx.execute_batch(SCHEMA_SQL)?;
    // v3 adds the mails table and v4 the shop tables, which SCHEMA_SQL has just created.
    if old && version(&tx)? < 2 {
        upgrade_to_v2(&tx)?;
    }
    if old && version(&tx)? < 5 {
        upgrade_to_v5(&tx)?;
    }
    if old && version(&tx)? < 6 {
        upgrade_to_v6(&tx)?;
    }
    if old && version(&tx)? < 7 {
        upgrade_to_v7(&tx)?;
    }
    if old && version(&tx)? < 8 {
        upgrade_to_v8(&tx)?;
    }
    if old && version(&tx)? < 9 {
        upgrade_to_v9(&tx)?;
    }
    if old && version(&tx)? < 10 {
        upgrade_to_v10(&tx)?;
    }
    // v11 adds the special operations, the mini games and the total assault and v12 the live events, all empty at first.
    // v16 adds a place for what belongs to mods that are off.
    if old {
        add_columns(&tx, "accounts", &ACCOUNT_MODES)?;
    }
    if old && version(&tx)? < 13 {
        upgrade_to_v13(&tx)?;
    }
    if old && version(&tx)? < 15 {
        upgrade_to_v15(&tx)?;
    }
    if old && version(&tx)? < 17 {
        upgrade_to_v17(&tx)?;
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS one_of_each_guard ON heroes(uid, hero_table_id) WHERE mercenary = 0",
    )?;
    // Purchases before v4 were counted but never delivered, so those counts must not block anyone.
    tx.execute_batch("DROP TABLE IF EXISTS normal_shops")?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// Adds number columns that start at 0.
fn add_columns(conn: &Connection, table: &str, columns: &[&str]) -> Result<()> {
    for column in columns {
        // SCHEMA_SQL has already added them if the old save had no such table.
        if conn.prepare(&format!("SELECT {column} FROM {table}")).is_err() {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"))?;
        }
    }
    Ok(())
}

/// v17 repairs saves that finished registration before `StartPackID = 4` instant contract tickets (`311..=315`) were
/// granted and are stuck on the tutorial gacha (`tutorial_step = NAMED`) without any contract ticket.
fn upgrade_to_v17(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT a.uid FROM accounts a
         WHERE a.registered = 1 AND a.tutorial_step = ?1
           AND NOT EXISTS (
               SELECT 1 FROM items i
               WHERE i.uid = a.uid AND i.item_table_id BETWEEN 311 AND 315 AND i.count > 0
           )",
    )?;
    let stuck_uids: Vec<i64> = stmt.query_map([NAMED], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for uid in stuck_uids {
        for ticket_id in 311..=315 {
            conn.execute(
                "INSERT OR IGNORE INTO items (uid, item_table_id, count) VALUES (?1, ?2, 1)",
                params![uid, ticket_id],
            )?;
        }
    }
    Ok(())
}

/// v15 stores which challenge of an event is open. Version 14 had joined the second one to the first one, with its seven
/// stages after the others and the points of both together. What cannot be told apart stays with the first one.
fn upgrade_to_v15(conn: &Connection) -> Result<()> {
    if conn.prepare("SELECT round FROM chosen_events").is_err() {
        conn.execute_batch("ALTER TABLE chosen_events ADD COLUMN round INTEGER NOT NULL DEFAULT 1")?;
    }
    conn.execute_batch(
        "UPDATE OR REPLACE challenge_records SET round = 2, stage = stage - 7 WHERE round = 1 AND stage > 7;
         INSERT OR IGNORE INTO challenge_points (uid, event_id, round, max_point, reward_level)
             SELECT uid, event_id, 2, max_point - 28, MAX(reward_level - 28, 0) FROM challenge_points
             WHERE round = 1 AND max_point > 28;
         UPDATE challenge_points SET max_point = 28, reward_level = MIN(reward_level, 28)
             WHERE round = 1 AND max_point > 28",
    )?;
    Ok(())
}

/// v5 stores the random options of stigmata.
fn upgrade_to_v5(conn: &Connection) -> Result<()> {
    let columns = ["option1_id", "option1_value", "option2_id", "option2_value", "option3_id", "option3_value"];
    add_columns(conn, "inheritances", &columns)
}

/// v6 stores the growth of heroes and equipment. Its new tables come from SCHEMA_SQL.
/// Older programs let any hero wear anything, so everything goes back into the bag once.
fn upgrade_to_v6(conn: &Connection) -> Result<()> {
    add_columns(conn, "accounts", &ACCOUNT_GROWTH)?;
    add_columns(conn, "heroes", &["weapon_skin_slot", "demigod_group", "demigod_skill", "demigod_skill_lv"])?;
    add_columns(conn, "inheritances", &["option_slot"])?;
    conn.execute_batch("UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0")?;
    Ok(())
}

/// v7 stores up to eight heroes per party with their places. Parties could not be renamed before,
/// so "Team 1" is always our own old default; the game shows its own name for an empty one.
fn upgrade_to_v7(conn: &Connection) -> Result<()> {
    add_columns(conn, "parties", &["protect_hero"])?;
    conn.execute("UPDATE parties SET party_name = '' WHERE party_name = 'Team 1'", [])?;
    for slot in 1..=6 {
        let column = format!("hero_slot{slot}");
        if conn.prepare(&format!("SELECT {column} FROM parties")).is_ok() {
            conn.execute_batch(&format!(
                "INSERT INTO party_heroes (uid, party_id, slot, hero_idx, position)
                 SELECT uid, party_id, {slot} - 1, {column}, {slot} FROM parties p
                 WHERE EXISTS (SELECT 1 FROM heroes h WHERE h.uid = p.uid AND h.hero_idx = p.{column})
                   AND NOT EXISTS (SELECT 1 FROM party_heroes o
                                   WHERE o.uid = p.uid AND o.party_id = p.party_id AND o.hero_idx = p.{column});
                 ALTER TABLE parties DROP COLUMN {column};"
            ))?;
        }
    }
    Ok(())
}

/// v8 remembers which goals of a stage are done instead of their number. The first goal always counted as the
/// victory. Battles of older programs cannot be finished any more.
fn upgrade_to_v8(conn: &Connection) -> Result<()> {
    add_columns(conn, "stage_clears", &["goals"])?;
    if conn.prepare("SELECT best_star FROM stage_clears").is_ok() {
        conn.execute_batch(
            "UPDATE stage_clears SET goals = CASE WHEN best_star >= 3 THEN 7 WHEN best_star = 2 THEN 3 ELSE 1 END;
             ALTER TABLE stage_clears DROP COLUMN best_star;",
        )?;
    }
    add_columns(conn, "active_battles", &["detail", "return_count", "latest_object"])?;
    conn.execute_batch("DELETE FROM active_battles")?;
    Ok(())
}

/// v9 lets a player have several mercenaries of the same kind, each with a name and traits, and gives everybody the
/// common traits they bring along.
fn upgrade_to_v9(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('heroes')")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let columns = columns.join(", ");
    // SQLite cannot drop the old rule "one hero per table id", so the table is written anew.
    conn.execute_batch(&format!(
        "{}
         INSERT INTO new_heroes ({columns}) SELECT {columns} FROM heroes;
         UPDATE sqlite_sequence SET seq = (SELECT seq FROM sqlite_sequence WHERE name = 'heroes')
             WHERE name = 'new_heroes';
         DROP TABLE heroes;
         ALTER TABLE new_heroes RENAME TO heroes;",
        heroes_sql("new_heroes")
    ))?;
    let mut stmt = conn.prepare(
        "SELECT hero_idx, hero_table_id, EXISTS (SELECT 1 FROM hero_traits t WHERE t.hero_idx = h.hero_idx) FROM heroes h",
    )?;
    let heroes: Vec<(i64, i32, bool)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    for (idx, id, has_traits) in heroes {
        // Without the best traits, because those would change the rarity.
        let recruit = gacha_tables().recruit(id, false);
        if let Some(r) = &recruit {
            conn.execute(
                "UPDATE heroes SET mercenary = 1, name_id = ?1, personal_trait = ?2, expert_trait = ?3 WHERE hero_idx = ?4",
                params![r.name, r.personal, r.expert, idx],
            )?;
        }
        if !has_traits {
            learn_traits(conn, idx, recruit.as_ref().map_or(gacha_tables().guard_traits(id), |r| &r.common))?;
        }
    }
    // Who left right after the name entry stood in a lobby without heroes and could not go on.
    conn.execute(
        "UPDATE accounts SET tutorial_step = ?1 WHERE registered = 1 AND tutorial_step = 0
             AND (SELECT COUNT(*) FROM heroes h WHERE h.uid = accounts.uid) < 2",
        [NAMED],
    )?;
    Ok(())
}

/// v10 counts for missions and remembers their rewards, attendance, passes and tribute. Before that nothing was paid,
/// so the old marks mean nothing. What the player owns now counts as obtained; what was spent is not known.
fn upgrade_to_v10(conn: &Connection) -> Result<()> {
    add_columns(conn, "accounts", &ACCOUNT_MISSIONS)?;
    if conn.prepare("SELECT heroes_json FROM special_training_records").is_err() {
        let sql = "ALTER TABLE special_training_records ADD COLUMN heroes_json TEXT NOT NULL DEFAULT '[]'";
        conn.execute_batch(sql)?;
    }
    conn.execute_batch("DROP TABLE IF EXISTS mission_claims; DROP TABLE IF EXISTS attendance_claims;")?;
    let mut stmt = conn.prepare("SELECT uid, COUNT(*) FROM heroes WHERE mercenary = 1 GROUP BY uid")?;
    for row in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (uid, amount) = row?;
        count(conn, uid, Deed::GetMercenary, amount)?;
    }
    let mut stmt = conn.prepare("SELECT uid, table_id FROM inheritances")?;
    for row in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (uid, id): (i64, i32) = row?;
        count(conn, uid, if item_tables().is_stigma(id) { Deed::GetStigma } else { Deed::GetWeapon }, 1)?;
    }
    // They were not obtained today.
    conn.execute("DELETE FROM goal_counts WHERE span != 0", [])?;
    Ok(())
}

/// v13 lets the player choose an event and gives each event its own counts. Before that they shared span 3, and the
/// period was the event.
fn upgrade_to_v13(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE goal_counts SET span = 1000 + period, period = 0 WHERE span = 3 AND period > 0;
         DELETE FROM goal_counts WHERE span = 3;",
    )?;
    Ok(())
}

const ACCOUNT_MISSIONS: [&str; 9] = [
    "beginner_done",
    "beginner_open_ms",
    "tribute_at_ms",
    "boost_day",
    "boosts",
    "training_level",
    "review_done",
    "visit_day",
    "comeback_ms",
];

const ACCOUNT_MODES: [&str; 11] = [
    "story_battle",
    "story_at_ms",
    "story_boost_day",
    "story_boosts",
    "coin_week",
    "event_game",
    "event_coins",
    "regular_coins",
    "war_id",
    "war_difficulty",
    "war_region",
];

const ACCOUNT_GROWTH: [&str; 16] = [
    "trait_point",
    "oil_hero_id",
    "oil_at_ms",
    "gear_expand",
    "hero_expand",
    "god_road1",
    "god_road2",
    "god_road3",
    "god_road4",
    "god_road5",
    "new_option_gear",
    "new_option_id",
    "new_option_value",
    "new_demigod_hero",
    "new_demigod_skill",
    "new_demigod_skill_lv",
];

/// v2 remembers registration and tutorial progress. Version 1 let every account skip registration
/// and stored a fixed hero rarity although nothing could raise it, so the real one is put back.
fn upgrade_to_v2(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "ALTER TABLE accounts ADD COLUMN registered INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE accounts ADD COLUMN tutorial_step INTEGER NOT NULL DEFAULT 0;
         UPDATE accounts SET registered = 1;",
    )?;
    let mut ids = conn.prepare("SELECT DISTINCT hero_table_id FROM heroes")?;
    for id in ids.query_map([], |r| r.get::<_, i32>(0))? {
        let id = id?;
        if let Some(hero) = tables().hero(id) {
            conn.execute("UPDATE heroes SET rarity_level = ?1 WHERE hero_table_id = ?2", params![hero.rarity, id])?;
        }
    }
    Ok(())
}

fn heroes_sql(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
    hero_idx          INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    hero_table_id     INTEGER NOT NULL,
    lv                INTEGER NOT NULL DEFAULT 1,
    exp               INTEGER NOT NULL DEFAULT 0,
    friendship_lv     INTEGER NOT NULL DEFAULT 0,
    friendship_score  INTEGER NOT NULL DEFAULT 0,
    rarity_level      INTEGER NOT NULL DEFAULT 3,
    class_grade       INTEGER NOT NULL DEFAULT 0,
    is_lock           INTEGER NOT NULL DEFAULT 0,
    body_size         INTEGER NOT NULL DEFAULT 0,
    weapon_skin_slot  INTEGER NOT NULL DEFAULT 0,
    demigod_group     INTEGER NOT NULL DEFAULT 0,
    demigod_skill     INTEGER NOT NULL DEFAULT 0,
    demigod_skill_lv  INTEGER NOT NULL DEFAULT 0,
    -- There can be many mercenaries with the same table id.
    mercenary         INTEGER NOT NULL DEFAULT 0,
    -- Rolled for mercenaries, 0 for guards.
    name_id           INTEGER NOT NULL DEFAULT 0,
    personal_trait    INTEGER NOT NULL DEFAULT 0,
    expert_trait      INTEGER NOT NULL DEFAULT 0
);"
    )
}

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS accounts (
    uid               INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        TEXT UNIQUE NOT NULL,
    nickname          TEXT NOT NULL DEFAULT 'Commander',
    ser_name          TEXT NOT NULL DEFAULT 'Local',
    user_tag          TEXT NOT NULL DEFAULT '#0001',
    faith_lv          INTEGER NOT NULL DEFAULT 1,
    faith_exp         INTEGER NOT NULL DEFAULT 0,
    gold              INTEGER NOT NULL DEFAULT 15000,
    cash              INTEGER NOT NULL DEFAULT 3000,
    cash_free         INTEGER NOT NULL DEFAULT 3000,
    active_party_id   INTEGER NOT NULL DEFAULT 1,
    lobby_hero_idx    INTEGER NOT NULL DEFAULT 1,
    lobby_bg_id       INTEGER NOT NULL DEFAULT 1,
    tutorial_step_bit INTEGER NOT NULL DEFAULT 0,
    registered        INTEGER NOT NULL DEFAULT 0,
    tutorial_step     INTEGER NOT NULL DEFAULT 0,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL,
    trait_point       INTEGER NOT NULL DEFAULT 0,
    -- The last hero who got oil, by table id.
    oil_hero_id       INTEGER NOT NULL DEFAULT 0,
    oil_at_ms         INTEGER NOT NULL DEFAULT 0,
    gear_expand       INTEGER NOT NULL DEFAULT 0,
    hero_expand       INTEGER NOT NULL DEFAULT 0,
    god_road1         INTEGER NOT NULL DEFAULT 0,
    god_road2         INTEGER NOT NULL DEFAULT 0,
    god_road3         INTEGER NOT NULL DEFAULT 0,
    god_road4         INTEGER NOT NULL DEFAULT 0,
    god_road5         INTEGER NOT NULL DEFAULT 0,
    -- A rolled option and a rolled demigod skill that wait for the decision of the player.
    new_option_gear   INTEGER NOT NULL DEFAULT 0,
    new_option_id     INTEGER NOT NULL DEFAULT 0,
    new_option_value  INTEGER NOT NULL DEFAULT 0,
    new_demigod_hero  INTEGER NOT NULL DEFAULT 0,
    new_demigod_skill INTEGER NOT NULL DEFAULT 0,
    new_demigod_skill_lv INTEGER NOT NULL DEFAULT 0,
    -- Finished groups of beginner goals. A start of 0 means the creation of the account, also for the tribute.
    beginner_done     INTEGER NOT NULL DEFAULT 0,
    beginner_open_ms  INTEGER NOT NULL DEFAULT 0,
    tribute_at_ms     INTEGER NOT NULL DEFAULT 0,
    boost_day         INTEGER NOT NULL DEFAULT 0,
    boosts            INTEGER NOT NULL DEFAULT 0,
    training_level    INTEGER NOT NULL DEFAULT 0,
    review_done       INTEGER NOT NULL DEFAULT 0,
    visit_day         INTEGER NOT NULL DEFAULT 0,
    comeback_ms       INTEGER NOT NULL DEFAULT 0,
    -- The special operation whose reward is being collected, and since when.
    story_battle      INTEGER NOT NULL DEFAULT 0,
    story_at_ms       INTEGER NOT NULL DEFAULT 0,
    story_boost_day   INTEGER NOT NULL DEFAULT 0,
    story_boosts      INTEGER NOT NULL DEFAULT 0,
    -- Coins of the mini games in this week: of the event game and of the regular ones.
    coin_week         INTEGER NOT NULL DEFAULT 0,
    event_game        INTEGER NOT NULL DEFAULT 0,
    event_coins       INTEGER NOT NULL DEFAULT 0,
    regular_coins     INTEGER NOT NULL DEFAULT 0,
    -- The running total assault, 0 for none.
    war_id            INTEGER NOT NULL DEFAULT 0,
    war_difficulty    INTEGER NOT NULL DEFAULT 0,
    war_region        INTEGER NOT NULL DEFAULT 0
);

-- Only what differs from the tables: raised skills and skills from books.
CREATE TABLE IF NOT EXISTS hero_skills (
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    skill_id          INTEGER NOT NULL,
    lv                INTEGER NOT NULL,
    PRIMARY KEY(hero_idx, skill_id)
);

-- The class chosen at each advancement, 0 = first class.
CREATE TABLE IF NOT EXISTS hero_classes (
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    step              INTEGER NOT NULL,
    class_id          INTEGER NOT NULL,
    PRIMARY KEY(hero_idx, step)
);

CREATE TABLE IF NOT EXISTS hero_traits (
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    pos               INTEGER NOT NULL,
    trait_id          INTEGER NOT NULL,
    PRIMARY KEY(hero_idx, pos)
);

CREATE TABLE IF NOT EXISTS traits (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    trait_id          INTEGER NOT NULL,
    count             INTEGER NOT NULL,
    PRIMARY KEY(uid, trait_id)
);

-- Worn accessories are not counted in the accessories table.
CREATE TABLE IF NOT EXISTS hero_accessories (
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    slot              INTEGER NOT NULL,
    table_id          INTEGER NOT NULL,
    bone              INTEGER NOT NULL,
    px INTEGER NOT NULL, py INTEGER NOT NULL, pz INTEGER NOT NULL,
    rx INTEGER NOT NULL, ry INTEGER NOT NULL, rz INTEGER NOT NULL,
    sx INTEGER NOT NULL, sy INTEGER NOT NULL, sz INTEGER NOT NULL,
    PRIMARY KEY(hero_idx, slot)
);

CREATE TABLE IF NOT EXISTS hero_skins (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    skin_table_id     INTEGER NOT NULL,
    is_equip          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, hero_idx, skin_table_id)
);

CREATE TABLE IF NOT EXISTS parties (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    party_id          INTEGER NOT NULL,
    party_name        TEXT NOT NULL DEFAULT '',
    protect_hero      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, party_id)
);

CREATE TABLE IF NOT EXISTS party_heroes (
    uid               INTEGER NOT NULL,
    party_id          INTEGER NOT NULL,
    slot              INTEGER NOT NULL,
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    position          INTEGER NOT NULL,
    PRIMARY KEY(uid, party_id, slot),
    FOREIGN KEY(uid, party_id) REFERENCES parties(uid, party_id) ON DELETE CASCADE
);

-- Skills and equipment of the protagonist, who has another set in every party.
CREATE TABLE IF NOT EXISTS party_skills (
    uid               INTEGER NOT NULL,
    party_id          INTEGER NOT NULL,
    slot              INTEGER NOT NULL,
    skill_id          INTEGER NOT NULL,
    PRIMARY KEY(uid, party_id, slot),
    FOREIGN KEY(uid, party_id) REFERENCES parties(uid, party_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS party_gear (
    uid               INTEGER NOT NULL,
    party_id          INTEGER NOT NULL,
    slot              INTEGER NOT NULL,
    inheritance_idx   INTEGER NOT NULL REFERENCES inheritances(inheritance_idx) ON DELETE CASCADE,
    PRIMARY KEY(uid, party_id, slot),
    FOREIGN KEY(uid, party_id) REFERENCES parties(uid, party_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS items (
    item_idx          INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    item_table_id     INTEGER NOT NULL,
    count             INTEGER NOT NULL DEFAULT 0,
    UNIQUE(uid, item_table_id)
);

CREATE TABLE IF NOT EXISTS mails (
    mail_idx          INTEGER PRIMARY KEY,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    title             TEXT NOT NULL,
    body              TEXT NOT NULL,
    rewards_json      TEXT NOT NULL DEFAULT '[]',
    sent_at_ms        INTEGER NOT NULL,
    expire_at_ms      INTEGER NOT NULL,
    claimed_at_ms     INTEGER
);

CREATE TABLE IF NOT EXISTS inheritances (
    inheritance_idx   INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    table_id          INTEGER NOT NULL,
    equip_hero_idx    INTEGER NOT NULL DEFAULT 0,
    equip_slot        INTEGER NOT NULL DEFAULT 0,
    lv                INTEGER NOT NULL DEFAULT 1,
    exp               INTEGER NOT NULL DEFAULT 0,
    skill_lv          INTEGER NOT NULL DEFAULT 1,
    is_lock           INTEGER NOT NULL DEFAULT 0,
    option1_id        INTEGER NOT NULL DEFAULT 0,
    option1_value     INTEGER NOT NULL DEFAULT 0,
    option2_id        INTEGER NOT NULL DEFAULT 0,
    option2_value     INTEGER NOT NULL DEFAULT 0,
    option3_id        INTEGER NOT NULL DEFAULT 0,
    option3_value     INTEGER NOT NULL DEFAULT 0,
    -- The only option that can still be rolled again, 0 = any.
    option_slot       INTEGER NOT NULL DEFAULT 0
);

-- kind: normal (goods_id = shop * 100 + slot), daily (slot), limited, pack. reset_at_ms 0 = never.
CREATE TABLE IF NOT EXISTS shop_purchases (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    kind              TEXT NOT NULL,
    goods_id          INTEGER NOT NULL,
    count             INTEGER NOT NULL,
    reset_at_ms       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, kind, goods_id)
);

CREATE TABLE IF NOT EXISTS daily_shops (
    uid               INTEGER PRIMARY KEY REFERENCES accounts(uid) ON DELETE CASCADE,
    refresh_cnt       INTEGER NOT NULL,
    reset_at_ms       INTEGER NOT NULL,
    slots_json        TEXT NOT NULL
);

-- AUTOINCREMENT: a purchase number must never be used twice.
CREATE TABLE IF NOT EXISTS pack_orders (
    purchase_idx      INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    pack_id           INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS monthly_pays (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    pay_id            INTEGER NOT NULL,
    expire_at_ms      INTEGER NOT NULL,
    next_reward_at_ms INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, pay_id)
);

CREATE TABLE IF NOT EXISTS season_passes (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    season_id         INTEGER NOT NULL,
    PRIMARY KEY(uid, season_id)
);

CREATE TABLE IF NOT EXISTS accessories (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    table_id          INTEGER NOT NULL,
    count             INTEGER NOT NULL,
    PRIMARY KEY(uid, table_id)
);

CREATE TABLE IF NOT EXISTS lobbies (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    lobby_id          INTEGER NOT NULL,
    PRIMARY KEY(uid, lobby_id)
);

CREATE TABLE IF NOT EXISTS stage_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    stage_id          INTEGER NOT NULL,
    -- Bit 0 is the victory, the next ones are the additional goals.
    goals             INTEGER NOT NULL DEFAULT 0,
    clear_count       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, stage_id)
);

CREATE TABLE IF NOT EXISTS active_battles (
    stage_key         INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    battle_kind       TEXT NOT NULL,
    stage_id          INTEGER NOT NULL,
    started_at_ms     INTEGER NOT NULL,
    -- Place in the daily list, boss difficulty, crack floor or the monsters fought in a dungeon.
    detail            INTEGER NOT NULL DEFAULT 0,
    return_count      INTEGER NOT NULL DEFAULT 0,
    -- Last used object of a dungeon: the client continues there.
    latest_object     INTEGER NOT NULL DEFAULT 0
);

-- Own heroes in a battle; they get the experience. Only dungeons keep the health.
CREATE TABLE IF NOT EXISTS battle_heroes (
    stage_key         INTEGER NOT NULL REFERENCES active_battles(stage_key) ON DELETE CASCADE,
    hero_idx          INTEGER NOT NULL REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    hp                INTEGER NOT NULL DEFAULT 0,
    max_hp            INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(stage_key, hero_idx)
);

-- Rounds the client saved to continue or rewind a battle.
CREATE TABLE IF NOT EXISTS battle_rounds (
    stage_key         INTEGER NOT NULL REFERENCES active_battles(stage_key) ON DELETE CASCADE,
    round             INTEGER NOT NULL,
    floor             INTEGER NOT NULL,
    info              TEXT NOT NULL,
    PRIMARY KEY(stage_key, round)
);

-- Counts belong to their day.
CREATE TABLE IF NOT EXISTS tickets (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    kind              INTEGER NOT NULL,
    count             INTEGER NOT NULL,
    bought            INTEGER NOT NULL DEFAULT 0,
    day               INTEGER NOT NULL,
    PRIMARY KEY(uid, kind)
);

-- The daily stages of one day; they stay the same when the faith level rises.
CREATE TABLE IF NOT EXISTS daily_stages (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    place             INTEGER NOT NULL,
    stage_id          INTEGER NOT NULL,
    done              INTEGER NOT NULL DEFAULT 0,
    day               INTEGER NOT NULL,
    PRIMARY KEY(uid, place)
);

CREATE TABLE IF NOT EXISTS dungeon_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    dungeon_id        INTEGER NOT NULL,
    all_clear         INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, dungeon_id)
);

-- Uses of a chest or position of a switch.
CREATE TABLE IF NOT EXISTS dungeon_objects (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    dungeon_id        INTEGER NOT NULL,
    object_id         INTEGER NOT NULL,
    status            INTEGER NOT NULL,
    PRIMARY KEY(uid, dungeon_id, object_id)
);

-- The day of the last victory.
CREATE TABLE IF NOT EXISTS boss_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    boss_id           INTEGER NOT NULL,
    difficulty        INTEGER NOT NULL,
    day               INTEGER NOT NULL,
    PRIMARY KEY(uid, boss_id, difficulty)
);

-- Highest cleared floor, and the floors that were paid in this week.
CREATE TABLE IF NOT EXISTS crack_progress (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    region            INTEGER NOT NULL,
    best              INTEGER NOT NULL,
    paid              INTEGER NOT NULL,
    limit_paid        INTEGER NOT NULL,
    week              INTEGER NOT NULL,
    PRIMARY KEY(uid, region)
);

-- A row exists once the area is recaptured. started_at_ms = 0 means nobody guards it.
CREATE TABLE IF NOT EXISTS harvests (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    harvest_id        INTEGER NOT NULL,
    started_at_ms     INTEGER NOT NULL DEFAULT 0,
    -- Monsters that attack at the end of the guard, 0 = none.
    monsters          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, harvest_id)
);

CREATE TABLE IF NOT EXISTS harvest_guards (
    hero_idx          INTEGER PRIMARY KEY REFERENCES heroes(hero_idx) ON DELETE CASCADE,
    uid               INTEGER NOT NULL,
    harvest_id        INTEGER NOT NULL,
    slot              INTEGER NOT NULL,
    FOREIGN KEY(uid, harvest_id) REFERENCES harvests(uid, harvest_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS special_training_records (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    table_id          INTEGER NOT NULL,
    best_score        INTEGER NOT NULL DEFAULT 0,
    clear_count       INTEGER NOT NULL DEFAULT 0,
    heroes_json       TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY(uid, table_id)
);

-- Results since the last one of rarity 5 and 4, and the free start dash.
CREATE TABLE IF NOT EXISTS gacha_progress (
    uid               INTEGER PRIMARY KEY REFERENCES accounts(uid) ON DELETE CASCADE,
    normal5           INTEGER NOT NULL DEFAULT 0,
    normal4           INTEGER NOT NULL DEFAULT 0,
    pickup5           INTEGER NOT NULL DEFAULT 0,
    pickup4           INTEGER NOT NULL DEFAULT 0,
    dash_used         INTEGER NOT NULL DEFAULT 0,
    dash_day          INTEGER NOT NULL DEFAULT 0,
    dash_done         INTEGER NOT NULL DEFAULT 0
);

-- Results of the last search of each banner. recruit_json is what was rolled for a mercenary.
CREATE TABLE IF NOT EXISTS gacha_waiting (
    waiting_idx       INTEGER PRIMARY KEY AUTOINCREMENT,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    banner            INTEGER NOT NULL,
    table_id          INTEGER NOT NULL,
    is_weapon         INTEGER NOT NULL DEFAULT 0,
    recruit_json      TEXT,
    contracted        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS gacha_waiting_of ON gacha_waiting(uid, banner);

-- What the player did: ever (0), on one day (1), in one week (2) and in an event (1000 + its id).
-- A count of another period is over.
CREATE TABLE IF NOT EXISTS goal_counts (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    span              INTEGER NOT NULL,
    goal              INTEGER NOT NULL,
    period            INTEGER NOT NULL,
    count             INTEGER NOT NULL,
    PRIMARY KEY(uid, span, goal)
);

-- Points of the current day or week; the bits are the collected missions and steps.
CREATE TABLE IF NOT EXISTS mission_points (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    weekly            INTEGER NOT NULL,
    period            INTEGER NOT NULL,
    points            INTEGER NOT NULL,
    missions          INTEGER NOT NULL,
    steps             INTEGER NOT NULL,
    PRIMARY KEY(uid, weekly)
);

-- Highest collected step.
CREATE TABLE IF NOT EXISTS achievement_steps (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    beginner          INTEGER NOT NULL,
    id                INTEGER NOT NULL,
    step              INTEGER NOT NULL,
    PRIMARY KEY(uid, beginner, id)
);

-- Collected cells (0) and lines (1).
CREATE TABLE IF NOT EXISTS growth_claims (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    kind              INTEGER NOT NULL,
    board             INTEGER NOT NULL,
    id                INTEGER NOT NULL,
    PRIMARY KEY(uid, kind, board, id)
);

CREATE TABLE IF NOT EXISTS season_progress (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    season_id         INTEGER NOT NULL,
    paid              INTEGER NOT NULL,
    points            INTEGER NOT NULL,
    level             INTEGER NOT NULL,
    PRIMARY KEY(uid, season_id, paid)
);

-- Regular (0), for new (1) and for returning players (2), and of a live event (3).
CREATE TABLE IF NOT EXISTS attendances (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    kind              INTEGER NOT NULL,
    id                INTEGER NOT NULL,
    days              INTEGER NOT NULL,
    last_day          INTEGER NOT NULL,
    paid              INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, kind, id)
);

CREATE TABLE IF NOT EXISTS pack_offers (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    pack_id           INTEGER NOT NULL,
    expire_at_ms      INTEGER NOT NULL,
    PRIMARY KEY(uid, pack_id)
);

CREATE TABLE IF NOT EXISTS app_chattings (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    table_id          INTEGER NOT NULL,
    state             INTEGER NOT NULL DEFAULT 1,
    selected_ids_json TEXT NOT NULL DEFAULT '[]',
    reg_time_ms       INTEGER NOT NULL,
    PRIMARY KEY(uid, table_id)
);

CREATE TABLE IF NOT EXISTS app_boards (
    uid                INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    table_id           INTEGER NOT NULL,
    comment_steps_json TEXT NOT NULL DEFAULT '[]',
    is_started         INTEGER NOT NULL DEFAULT 1,
    is_favorite        INTEGER NOT NULL DEFAULT 0,
    is_complete_event  INTEGER NOT NULL DEFAULT 0,
    reg_time_ms        INTEGER NOT NULL,
    PRIMARY KEY(uid, table_id)
);

-- Cleared special operations with the round of the fastest victory.
CREATE TABLE IF NOT EXISTS story_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    battle_id         INTEGER NOT NULL,
    clear_round       INTEGER NOT NULL,
    PRIMARY KEY(uid, battle_id)
);

CREATE TABLE IF NOT EXISTS mini_game_scores (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    game_id           INTEGER NOT NULL,
    best_score        INTEGER NOT NULL,
    PRIMARY KEY(uid, game_id)
);

-- Reached goals of a mini game. Slot 0 is the reward for all of them.
CREATE TABLE IF NOT EXISTS mini_game_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    game_id           INTEGER NOT NULL,
    slot              INTEGER NOT NULL,
    paid              INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, game_id, slot)
);

CREATE TABLE IF NOT EXISTS war_records (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    war_id            INTEGER NOT NULL,
    -- One bit for each finished difficulty.
    cleared           INTEGER NOT NULL DEFAULT 0,
    exp               INTEGER NOT NULL DEFAULT 0,
    reward_level      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, war_id)
);

-- The event the player opened in the launcher. Without a row the original calendar counts.
CREATE TABLE IF NOT EXISTS chosen_events (
    uid               INTEGER PRIMARY KEY REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    since_ms          INTEGER NOT NULL,
    -- The open challenge of a permanent event, counted from 1.
    round             INTEGER NOT NULL DEFAULT 1
);

-- One bit for each completed goal, as in stage_clears.
CREATE TABLE IF NOT EXISTS event_stage_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    stage_id          INTEGER NOT NULL,
    goals             INTEGER NOT NULL,
    clear_count       INTEGER NOT NULL,
    PRIMARY KEY(uid, event_id, stage_id)
);

-- Last victory in each stage of a challenge. Difficulty 0 was won once and then reset.
CREATE TABLE IF NOT EXISTS challenge_records (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    round             INTEGER NOT NULL,
    stage             INTEGER NOT NULL,
    difficulty        INTEGER NOT NULL,
    protect           INTEGER NOT NULL,
    -- Heroes and their positions.
    party_json        TEXT NOT NULL,
    PRIMARY KEY(uid, event_id, round, stage)
);

CREATE TABLE IF NOT EXISTS challenge_points (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    round             INTEGER NOT NULL,
    max_point         INTEGER NOT NULL,
    reward_level      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(uid, event_id, round)
);

-- Who fights in the challenge battle that is running, with positions.
CREATE TABLE IF NOT EXISTS challenge_parties (
    stage_key         INTEGER PRIMARY KEY REFERENCES active_battles(stage_key) ON DELETE CASCADE,
    protect           INTEGER NOT NULL,
    party_json        TEXT NOT NULL
);

-- One bit for each completed goal of a defence battle.
CREATE TABLE IF NOT EXISTS defence_clears (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    round             INTEGER NOT NULL,
    stage             INTEGER NOT NULL,
    difficulty        INTEGER NOT NULL,
    goals             INTEGER NOT NULL,
    PRIMARY KEY(uid, event_id, round, stage, difficulty)
);

CREATE TABLE IF NOT EXISTS defence_rewards (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    event_id          INTEGER NOT NULL,
    round             INTEGER NOT NULL,
    reward_level      INTEGER NOT NULL,
    PRIMARY KEY(uid, event_id, round)
);

-- Regions cleared in the running total assault.
CREATE TABLE IF NOT EXISTS war_regions (
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    region_id         INTEGER NOT NULL,
    PRIMARY KEY(uid, region_id)
);

-- The region that is being played. The client simulates it and uploads what changed.
CREATE TABLE IF NOT EXISTS war_boards (
    uid               INTEGER PRIMARY KEY REFERENCES accounts(uid) ON DELETE CASCADE,
    board_json        TEXT NOT NULL
);

-- Rows of other tables that belong to mods that are off. See `mod_ops`.
CREATE TABLE IF NOT EXISTS put_away (
    id                INTEGER PRIMARY KEY,
    uid               INTEGER NOT NULL REFERENCES accounts(uid) ON DELETE CASCADE,
    source            TEXT NOT NULL,
    content           TEXT NOT NULL
);
"#;
