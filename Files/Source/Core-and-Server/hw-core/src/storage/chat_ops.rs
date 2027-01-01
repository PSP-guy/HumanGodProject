//! Friendship, Whisper Chat (轻语聊), Whisper Plus (轻语Plus) & GM Save-Editor ops.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

use crate::chat_tables::{chat_tables, Board};
use crate::dto::{AppBoardData, AppChattingData, ChangedItemData, EventRewardData, HeroData, HeroFriendshipData};
use crate::game_error::GameError;
use crate::growth_tables::growth_tables;
use crate::stage_tables::stage_tables;
use crate::storage::economy_ops::consume_item;
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::{load_hero, load_heroes};
use crate::storage::item_ops::item_id;
use crate::storage::look_ops::unlock_skins;
use crate::storage::reward_ops::{level_data, Gains};
use crate::storage::{now_ms, word, NormalizedStore};
use crate::table::HERO_IDS;

/// What starts a friendship event.
#[derive(Debug, Clone, Copy)]
pub enum EventSource {
    Chat(u16),
    Board(u16),
}

/// Chats that wait for the player. The ones that exist already are left alone.
pub(super) fn unlock_chats(tx: &Transaction, uid: i64, ids: &[u16]) -> Result<Vec<AppChattingData>> {
    let mut sql = tx.prepare(
        "INSERT OR IGNORE INTO app_chattings (uid, table_id, state, selected_ids_json, reg_time_ms)
         VALUES (?1, ?2, 0, '[]', ?3)",
    )?;
    let (mut added, reg_time) = (Vec::new(), now_ms());
    for &id in ids {
        if sql.execute(params![uid, id, reg_time])? > 0 {
            let selected_chtting_ids = Some(Vec::new());
            added.push(AppChattingData {
                app_chatting_table_id: id,
                chatting_state: 0,
                selected_chtting_ids,
                reg_time,
            });
        }
    }
    Ok(added)
}

/// The same for posts.
pub(super) fn unlock_boards(tx: &Transaction, uid: i64, ids: &[u16]) -> Result<Vec<AppBoardData>> {
    let mut sql =
        tx.prepare("INSERT OR IGNORE INTO app_boards (uid, table_id, is_started, reg_time_ms) VALUES (?1, ?2, 0, ?3)")?;
    let (mut added, reg_time) = (Vec::new(), now_ms());
    for &id in ids {
        if sql.execute(params![uid, id, reg_time])? > 0 {
            let app_board_comment_steps = Some(vec![0; BOARD_STEPS]);
            added.push(AppBoardData {
                app_board_table_id: id,
                app_board_comment_steps,
                reg_time,
                ..Default::default()
            });
        }
    }
    Ok(added)
}

/// States of a chat after "unread".
const CHAT_STARTED: i8 = 1;
const CHAT_DONE: i8 = 2;
const EVENT_DONE: i8 = 3;

fn steps(row: &Row, column: usize) -> rusqlite::Result<Vec<i8>> {
    let ids: Vec<i64> = serde_json::from_str(&row.get::<_, String>(column)?).unwrap_or_default();
    Ok(ids.into_iter().map(|v| v.clamp(i8::MIN.into(), i8::MAX.into()) as i8).collect())
}

/// Chats the game still has: all of them, or one.
fn chats(conn: &Connection, uid: i64, only: Option<u16>) -> Result<Vec<AppChattingData>> {
    let mut sql = conn.prepare(
        "SELECT table_id, state, selected_ids_json, reg_time_ms
         FROM app_chattings WHERE uid = ?1 AND (?2 IS NULL OR table_id = ?2) ORDER BY table_id",
    )?;
    let rows = sql.query_map(params![uid, only], |r| {
        Ok(AppChattingData {
            app_chatting_table_id: word(r, 0)?,
            chatting_state: r.get::<_, i64>(1)?.clamp(0, EVENT_DONE.into()) as i8,
            selected_chtting_ids: Some(steps(r, 2)?),
            reg_time: r.get(3)?,
        })
    })?;
    let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.retain(|c| chat_tables().chats.contains_key(&c.app_chatting_table_id));
    Ok(rows)
}

/// The client always keeps this many steps for a post, however few groups of comments it has. With a shorter list in
/// an answer it stops there and loses the other posts of the same answer.
const BOARD_STEPS: usize = 10;

/// The same for posts.
fn boards(conn: &Connection, uid: i64, only: Option<u16>) -> Result<Vec<AppBoardData>> {
    let mut sql = conn.prepare(
        "SELECT table_id, comment_steps_json, is_started, is_favorite, is_complete_event, reg_time_ms
         FROM app_boards WHERE uid = ?1 AND (?2 IS NULL OR table_id = ?2) ORDER BY table_id",
    )?;
    let flag = |r: &Row, column| Ok::<_, rusqlite::Error>(u8::from(r.get::<_, i64>(column)? != 0));
    let rows = sql.query_map(params![uid, only], |r| {
        Ok(AppBoardData {
            app_board_table_id: word(r, 0)?,
            app_board_comment_steps: Some(steps(r, 1)?),
            is_started_board: flag(r, 2)?,
            is_favorite: flag(r, 3)?,
            is_complete_event: flag(r, 4)?,
            reg_time: r.get(5)?,
        })
    })?;
    let mut known = Vec::new();
    for row in rows {
        let mut board = row?;
        let Some(table) = chat_tables().boards.get(&board.app_board_table_id) else { continue };
        let steps = board.app_board_comment_steps.get_or_insert_default();
        steps.truncate(table.groups);
        steps.resize(table.groups.max(BOARD_STEPS), 0);
        known.push(board);
    }
    Ok(known)
}

/// A post that has appeared, with its table row.
fn started_board(tx: &Transaction, uid: i64, id: u16) -> Result<(AppBoardData, &'static Board)> {
    let table = chat_tables().boards.get(&id).ok_or(GameError::UnknownBoard)?;
    let board = boards(tx, uid, Some(id))?.pop().filter(|b| b.is_started_board != 0);
    Ok((board.ok_or(GameError::BoardNotStarted)?, table))
}

fn event_leads_to(hero: i32, lv: u8) -> bool {
    let leads = |reward: &i32| stage_tables().reward(*reward).is_some_and(|r| r.friend == Some((hero, lv)));
    chat_tables().events.values().any(leads)
}

/// Whether this level waits for an event. For the heroes of the game it always does, even if there is none.
fn has_event(hero: i32, lv: u8) -> bool {
    !HERO_IDS.contains(&hero) || event_leads_to(hero, lv)
}

/// Raises a friendship to a level, if it is lower, and adds points up to the hero's overall maximum score.
/// Points may overflow past the current level's threshold (the client renders them in `_friendshipPointImage`),
/// while the next level itself still waits for its friendship event. A mod hero without events levels up with points.
fn befriend(tx: &Transaction, hero: &HeroData, lv: u8, points: i64) -> Result<HeroFriendshipData> {
    let (tables, id) = (growth_tables(), hero.hero_table_id);
    let max_lv = tables.max_friendship(id);
    let mut lv = hero.friendship_lv.max(lv).min(max_lv);
    let before = i64::from(hero.friendship_score);
    while lv < max_lv
        && before.saturating_add(points) >= tables.friendship_scores(id, lv).1.into()
        && !has_event(id, lv + 1)
    {
        lv += 1;
    }
    let (start, _) = tables.friendship_scores(id, lv);
    let max_score = tables.max_friendship_score(id);
    let score = before.saturating_add(points).clamp(start.into(), max_score.into()) as u16;
    let sql = "UPDATE heroes SET friendship_lv = ?1, friendship_score = ?2 WHERE hero_idx = ?3";
    tx.execute(sql, params![lv, score, hero.hero_idx])?;
    Ok(HeroFriendshipData {
        hero_idx: hero.hero_idx,
        friendship_lv: lv,
        friendship_score: score,
        add_friendship_score: score.saturating_sub(hero.friendship_score),
    })
}

fn owned(tx: &Transaction, uid: i64, hero_table_id: i32) -> Result<Option<HeroData>> {
    let sql = "SELECT hero_idx FROM heroes WHERE uid = ?1 AND hero_table_id = ?2";
    let idx = tx.query_row(sql, params![uid, hero_table_id], |r| r.get(0)).optional()?;
    idx.map(|idx| load_hero(tx, uid, idx)).transpose()
}

/// Points for a hero. `None` if the player does not have the hero or the friendship cannot rise now.
fn please(tx: &Transaction, uid: i64, hero_table_id: i32, points: u16) -> Result<Option<HeroFriendshipData>> {
    let Some(hero) = owned(tx, uid, hero_table_id)? else { return Ok(None) };
    Ok(Some(befriend(tx, &hero, 0, points.into())?).filter(|f| f.add_friendship_score > 0))
}

/// Whether the friendship of a hero can reach the last level. Some heroes of the game have levels but no events,
/// while a hero of a mod without events rises with points.
fn can_befriend(hero: i32) -> bool {
    let max = growth_tables().max_friendship(hero);
    max > 0 && (HERO_IDS.contains(&hero) || event_leads_to(hero, max))
}

/// What `finish_friendships` changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Finished {
    pub heroes: usize,
    pub chats: usize,
    pub boards: usize,
    pub events: usize,
}

/// Which chats and posts are over when the friendship of these heroes is.
struct Circle {
    friends: HashSet<i32>,
    owned: HashSet<i32>,
    /// Heroes whose events bring a chat or a post.
    chats: HashMap<u16, Vec<i32>>,
    boards: HashMap<u16, Vec<i32>>,
}

impl Circle {
    fn new(owned: HashSet<i32>) -> Self {
        let friends = owned.iter().copied().filter(|id| can_befriend(*id)).collect();
        let (mut chats, mut boards) = (HashMap::<_, Vec<_>>::new(), HashMap::<_, Vec<_>>::new());
        for reward in chat_tables().events.values().filter_map(|id| stage_tables().reward(*id)) {
            let Some((hero, _)) = reward.friend else { continue };
            reward.chats.iter().for_each(|id| chats.entry(*id).or_default().push(hero));
            reward.boards.iter().for_each(|id| boards.entry(*id).or_default().push(hero));
        }
        Self { friends, owned, chats, boards }
    }

    /// An event belongs to the hero whose friendship it raises, even if it starts in the chat of another.
    /// Anything else needs everybody it is about, so nothing is over that waits for a hero who is not there.
    fn covers(&self, event: i32, about: impl Iterator<Item = i32>, brought_by: Option<&Vec<i32>>) -> bool {
        if let Some(reward) = chat_tables().events.get(&event) {
            let hero = stage_tables().reward(*reward).and_then(|r| r.friend);
            return hero.is_some_and(|(hero, _)| self.friends.contains(&hero));
        }
        if brought_by.is_some_and(|heroes| !heroes.iter().any(|id| self.friends.contains(id))) {
            return false;
        }
        let about: Vec<i32> = about.filter(|id| can_befriend(*id)).collect();
        match about.is_empty() {
            true => brought_by.is_some(),
            false => about.iter().all(|id| self.owned.contains(id)),
        }
    }
}

/// Takes every owned hero with a friendship to its end, with the chats, posts and events on the way there.
/// Events that were not over yet pay as usual. What the player has read and answered stays.
pub(super) fn finish_friendships(tx: &Transaction, uid: i64) -> Result<Finished> {
    let heroes = load_heroes(tx, uid, None)?;
    let circle = Circle::new(heroes.iter().map(|h| h.hero_table_id).collect());
    let (tables, mut done, mut rewards) = (chat_tables(), Finished::default(), Vec::new());

    for hero in heroes.iter().filter(|h| circle.friends.contains(&h.hero_table_id)) {
        let id = hero.hero_table_id;
        let (lv, score) = (growth_tables().max_friendship(id), growth_tables().max_friendship_score(id));
        done.heroes += tx.execute(
            "UPDATE heroes SET friendship_lv = ?1, friendship_score = ?2
             WHERE hero_idx = ?3 AND (friendship_lv <> ?1 OR friendship_score <> ?2)",
            params![lv, score, hero.hero_idx],
        )?;
    }

    let states: HashMap<u16, i8> =
        chats(tx, uid, None)?.into_iter().map(|c| (c.app_chatting_table_id, c.chatting_state)).collect();
    let mut over_chats = Vec::new();
    for (&id, chat) in &tables.chats {
        let about = chat.heroes.iter().chain(&chat.needs).copied();
        let end = if tables.events.contains_key(&chat.event) { EVENT_DONE } else { CHAT_DONE };
        let is_over = states.get(&id).is_some_and(|state| *state >= end);
        let covers = match chat.story_of {
            0 => circle.covers(chat.event, about, circle.chats.get(&id)),
            hero => circle.friends.contains(&hero),
        };
        if !is_over && covers {
            rewards.extend(tables.events.get(&chat.event));
            over_chats.push((id, end, serde_json::to_string(&chat.answers)?));
        }
    }
    let known: HashMap<u16, AppBoardData> =
        boards(tx, uid, None)?.into_iter().map(|b| (b.app_board_table_id, b)).collect();
    let mut over_boards = Vec::new();
    for (&id, table) in &tables.boards {
        let about = table.needs.iter().copied().chain([table.hero]);
        if !circle.covers(table.event, about, circle.boards.get(&id)) {
            continue;
        }
        let old = known.get(&id);
        let before = old.and_then(|b| b.app_board_comment_steps.clone()).unwrap_or_else(|| vec![0; BOARD_STEPS]);
        let mut steps = before.clone();
        steps.resize(table.groups.max(BOARD_STEPS), 0);
        table.write_all(&mut steps);
        let has_event = tables.events.contains_key(&table.event);
        let pays = has_event && old.is_none_or(|b| b.is_complete_event == 0);
        if pays || steps != before || old.is_none_or(|b| b.is_started_board == 0 || b.is_favorite == 0) {
            rewards.extend(tables.events.get(&table.event).filter(|_| pays));
            over_boards.push((id, serde_json::to_string(&steps)?, has_event));
        }
    }

    (done.chats, done.boards, done.events) = (over_chats.len(), over_boards.len(), rewards.len());
    // The rewards bring new chats and posts as unread, so they come first.
    Gains::roll(rewards)?.pay(tx, uid, &[])?;
    let now = now_ms();
    for (id, state, answers) in over_chats {
        tx.execute(
            "INSERT INTO app_chattings (uid, table_id, state, selected_ids_json, reg_time_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(uid, table_id) DO UPDATE SET state = excluded.state,
                 selected_ids_json = CASE WHEN state < ?6 THEN excluded.selected_ids_json ELSE selected_ids_json END",
            params![uid, id, state, answers, now, CHAT_DONE],
        )?;
    }
    for (id, steps, has_event) in over_boards {
        tx.execute(
            "INSERT INTO app_boards
                 (uid, table_id, comment_steps_json, is_started, is_favorite, is_complete_event, reg_time_ms)
             VALUES (?1, ?2, ?3, 1, 1, ?4, ?5)
             ON CONFLICT(uid, table_id) DO UPDATE SET comment_steps_json = excluded.comment_steps_json,
                 is_started = 1, is_favorite = 1, is_complete_event = MAX(is_complete_event, excluded.is_complete_event)",
            params![uid, id, steps, has_event, now],
        )?;
    }
    Ok(done)
}

impl NormalizedStore {
    pub fn load_app_chattings(&self, account_id: &str) -> Result<Vec<AppChattingData>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        chats(&self.connect()?, uid, None)
    }

    /// The client says which chats appear. One that is already further stays as it is.
    pub fn start_app_chattings(&self, account_id: &str, ids: &[u16]) -> Result<Vec<AppChattingData>> {
        self.change(account_id, |tx, uid| {
            let mut started = Vec::with_capacity(ids.len());
            for &id in ids {
                if !chat_tables().chats.contains_key(&id) {
                    return Err(GameError::UnknownChat.into());
                }
                tx.execute(
                    "INSERT INTO app_chattings (uid, table_id, state, selected_ids_json, reg_time_ms)
                     VALUES (?1, ?2, ?3, '[]', ?4)
                     ON CONFLICT(uid, table_id) DO UPDATE SET state = MAX(state, excluded.state)",
                    params![uid, id, CHAT_STARTED, now_ms()],
                )?;
                started.extend(chats(tx, uid, Some(id))?);
            }
            Ok(started)
        })
    }

    /// Everybody in the room likes a chat, but only the first time.
    pub fn end_app_chatting(
        &self,
        account_id: &str,
        id: u16,
        selected: Vec<i8>,
    ) -> Result<(AppChattingData, Vec<HeroFriendshipData>)> {
        self.change(account_id, |tx, uid| {
            let table = chat_tables().chats.get(&id).ok_or(GameError::UnknownChat)?;
            let done = tx.execute(
                "INSERT INTO app_chattings (uid, table_id, state, selected_ids_json, reg_time_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(uid, table_id) DO UPDATE
                     SET state = excluded.state, selected_ids_json = excluded.selected_ids_json
                     WHERE state < excluded.state",
                params![uid, id, CHAT_DONE, serde_json::to_string(&selected)?, now_ms()],
            )?;
            let mut friends = Vec::new();
            if done > 0 {
                for hero in &table.heroes {
                    friends.extend(please(tx, uid, *hero, chat_tables().points.chat)?);
                }
            }
            Ok((chats(tx, uid, Some(id))?.pop().ok_or(GameError::UnknownChat)?, friends))
        })
    }

    pub fn load_app_boards(&self, account_id: &str) -> Result<Vec<AppBoardData>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        boards(&self.connect()?, uid, None)
    }

    pub fn start_app_boards(&self, account_id: &str, ids: &[u16]) -> Result<Vec<AppBoardData>> {
        self.change(account_id, |tx, uid| {
            let mut started = Vec::with_capacity(ids.len());
            for &id in ids {
                if !chat_tables().boards.contains_key(&id) {
                    return Err(GameError::UnknownBoard.into());
                }
                tx.execute(
                    "INSERT INTO app_boards (uid, table_id, is_started, reg_time_ms) VALUES (?1, ?2, 1, ?3)
                     ON CONFLICT(uid, table_id) DO UPDATE SET is_started = 1",
                    params![uid, id, now_ms()],
                )?;
                started.extend(boards(tx, uid, Some(id))?);
            }
            Ok(started)
        })
    }

    /// Writes a comment of the player. A comment that is there already changes nothing.
    pub fn comment_on_board(
        &self,
        account_id: &str,
        id: u16,
        group: u8,
        step: u8,
    ) -> Result<(AppBoardData, Option<HeroFriendshipData>)> {
        self.change(account_id, |tx, uid| {
            let (mut board, table) = started_board(tx, uid, id)?;
            let hero = table.reply(group, step).ok_or(GameError::WrongComment)?;
            let steps = board.app_board_comment_steps.get_or_insert_default();
            let last = steps.get_mut(usize::from(group) - 1).ok_or(GameError::WrongComment)?;
            let step = i8::try_from(step).map_err(|_| GameError::WrongComment)?;
            if *last >= step {
                return Ok((board, None));
            }
            *last = step;
            tx.execute(
                "UPDATE app_boards SET comment_steps_json = ?1 WHERE uid = ?2 AND table_id = ?3",
                params![serde_json::to_string(steps)?, uid, id],
            )?;
            Ok((board, please(tx, uid, hero, chat_tables().points.comment)?))
        })
    }

    /// A post can be liked once and stays liked.
    pub fn like_board(&self, account_id: &str, id: u16) -> Result<(AppBoardData, Option<HeroFriendshipData>)> {
        self.change(account_id, |tx, uid| {
            let (board, table) = started_board(tx, uid, id)?;
            if board.is_favorite != 0 {
                return Ok((board, None));
            }
            tx.execute("UPDATE app_boards SET is_favorite = 1 WHERE uid = ?1 AND table_id = ?2", params![uid, id])?;
            let friend = please(tx, uid, table.hero, chat_tables().points.like)?;
            Ok((AppBoardData { is_favorite: 1, ..board }, friend))
        })
    }

    /// Pays the event of a chat or a post once: money, new chats and posts, and the next level of the friendship.
    pub fn end_friendship_event(&self, account_id: &str, event: i32, from: EventSource) -> Result<EventRewardData> {
        self.change(account_id, |tx, uid| {
            let (starts, state, sql) = match from {
                EventSource::Chat(id) => (
                    chat_tables().chats.get(&id).ok_or(GameError::UnknownChat)?.event,
                    chats(tx, uid, Some(id))?.pop().map(|c| c.chatting_state),
                    "UPDATE app_chattings SET state = 3 WHERE uid = ?1 AND table_id = ?2",
                ),
                EventSource::Board(id) => (
                    chat_tables().boards.get(&id).ok_or(GameError::UnknownBoard)?.event,
                    boards(tx, uid, Some(id))?.pop().map(|b| match b.is_complete_event {
                        0 => b.is_started_board as i8,
                        _ => EVENT_DONE,
                    }),
                    "UPDATE app_boards SET is_complete_event = 1 WHERE uid = ?1 AND table_id = ?2",
                ),
            };
            let reward = chat_tables().events.get(&event).filter(|_| event == starts);
            let reward = *reward.ok_or(GameError::WrongFriendshipEvent)?;
            match state {
                None | Some(0) => return Err(GameError::FriendshipEventNotStarted.into()),
                Some(EVENT_DONE) => return Err(GameError::FriendshipEventOver.into()),
                Some(_) => {}
            }
            let (EventSource::Chat(id) | EventSource::Board(id)) = from;
            tx.execute(sql, params![uid, id])?;
            let mut paid = Gains::roll([reward])?.pay(tx, uid, &[])?;
            if let Some((hero, lv)) = stage_tables().reward(reward).and_then(|r| r.friend) {
                if let Some(hero) = owned(tx, uid, hero)? {
                    befriend(tx, &hero, lv, chat_tables().points.event.into())?;
                    let hero = level_data(load_hero(tx, uid, hero.hero_idx)?);
                    paid.hero_level_up_datas.get_or_insert_default().push(Some(Box::new(hero)));
                }
            }
            Ok(paid)
        })
    }

    /// A gift raises the friendship up to the hero's overall maximum score (matching client `GameHero.get_CanAddFriendship`).
    pub fn present_item_to_hero(
        &self,
        account_id: &str,
        hero_idx: i64,
        item_idx: i64,
        item_count: i32,
    ) -> Result<(ChangedItemData, u16, Vec<u16>)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            let id = item_id(tx, uid, item_idx)?;
            let (skins, points) = match unlock_skins(tx, uid, &hero, id)? {
                Some((skins, _)) if item_count <= 0 || (!skins.is_empty() && item_count != 1) => {
                    return Err(GameError::InvalidValues.into());
                }
                Some((skins, points)) => (skins, i64::from(item_count).saturating_mul(i64::from(points))),
                None => {
                    let value = growth_tables().gift_value(hero.hero_table_id, id).ok_or(GameError::WrongItemKind)?;
                    let max_lv = growth_tables().max_friendship(hero.hero_table_id);
                    let max_score = growth_tables().max_friendship_score(hero.hero_table_id);
                    if hero.friendship_lv >= max_lv || hero.friendship_score >= max_score {
                        return Err(GameError::FriendshipFull.into());
                    }
                    count(tx, uid, Deed::GiveGift, item_count.into())?;
                    (Vec::new(), i64::from(item_count).saturating_mul(value))
                }
            };
            let changed = consume_item(tx, uid, item_idx, item_count)?;
            Ok((changed, befriend(tx, &hero, 0, points)?.friendship_score, skins))
        })
    }

    // ---- GM / Save Editor Ops ----

    pub fn gm_set_currency(&self, account_id: &str, gold: i64, cash: i32, cash_free: i32) -> Result<()> {
        let acc = self.get_or_create_account(account_id, "Commander")?;
        let conn = self.connect()?;
        conn.execute(
            "UPDATE accounts SET gold = ?1, cash = ?2, cash_free = ?3, updated_at_ms = ?4 WHERE uid = ?5",
            params![gold.max(0), cash.max(0), cash_free.max(0), now_ms(), acc.uid],
        )?;
        Ok(())
    }

    pub fn gm_set_hero_friendship(&self, account_id: &str, hero_idx: i64, lv: u8, score: u16) -> Result<()> {
        let acc = self.get_or_create_account(account_id, "Commander")?;
        let conn = self.connect()?;
        conn.execute(
            "UPDATE heroes SET friendship_lv = ?1, friendship_score = ?2 WHERE uid = ?3 AND hero_idx = ?4",
            params![lv as i64, score as i64, acc.uid, hero_idx],
        )?;
        Ok(())
    }

    pub fn gm_reset_account(&self, account_id: &str) -> Result<()> {
        let conn = self.connect()?;
        conn.execute("DELETE FROM accounts WHERE account_id = ?1", params![account_id])?;
        let _ = self.get_or_create_account(account_id, "Commander")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    const GOLD: &str = "SELECT gold FROM accounts";

    fn bond(s: &NormalizedStore, idx: i64) -> (u8, u16) {
        let hero = saved_hero(s, idx);
        (hero.friendship_lv, hero.friendship_score)
    }

    fn number(s: &NormalizedStore, sql: &str) -> i64 {
        s.connect().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn state(s: &NormalizedStore, id: u16) -> Option<i8> {
        let chats = s.load_app_chattings(ACC).unwrap();
        chats.iter().find(|c| c.app_chatting_table_id == id).map(|c| c.chatting_state)
    }

    #[test]
    fn an_event_raises_the_friendship_and_pays_once() {
        let (_dir, s) = store();
        let seven = hero(&s, 7, 1, 3);
        let end = || s.end_friendship_event(ACC, 1, EventSource::Chat(26));
        assert_eq!(refusal(end()), GameError::FriendshipEventNotStarted);
        s.start_app_chattings(ACC, &[26]).unwrap();
        // Chat points can already accumulate before the first level-up event (overflow gauge), then event adds +50 and raises Lv0 -> Lv1.
        let chat_gain = s.end_app_chatting(ACC, 26, vec![1]).unwrap().1;
        assert_eq!((chat_gain[0].friendship_lv, chat_gain[0].friendship_score, chat_gain[0].add_friendship_score), (0, 25, 25));
        let gold = number(&s, GOLD);
        let paid = end().unwrap();
        assert_eq!((bond(&s, seven), number(&s, GOLD) - gold), ((1, 75), 10_000));
        let raised = paid.hero_level_up_datas.unwrap().pop().flatten().unwrap();
        assert_eq!((raised.hero_idx, raised.friendship_lv, raised.friendship_score, raised.lv), (seven, 1, 75, 1));
        let ids = |rows: Vec<Option<Box<AppChattingData>>>| {
            rows.into_iter().flatten().map(|c| (c.app_chatting_table_id, c.chatting_state)).collect::<Vec<_>>()
        };
        assert_eq!(ids(paid.add_app_chatting_datas.unwrap()), [(35, 0), (40, 0)]);
        let board = paid.add_app_board_datas.unwrap().pop().flatten().unwrap();
        assert_eq!((board.app_board_table_id, board.app_board_comment_steps), (11, Some(vec![0; BOARD_STEPS])));
        assert_eq!(state(&s, 26), Some(3));
        assert_eq!(refusal(end()), GameError::FriendshipEventOver);
        // Neither a repeated start nor a repeated end takes the event back.
        assert_eq!(s.start_app_chattings(ACC, &[26]).unwrap()[0].chatting_state, 3);
        let (chat, friends) = s.end_app_chatting(ACC, 26, vec![2]).unwrap();
        assert_eq!((chat.chatting_state, chat.selected_chtting_ids, friends.len()), (3, Some(vec![1]), 0));
        assert_eq!(number(&s, GOLD) - gold, 10_000);
    }

    #[test]
    fn a_post_can_start_an_event_too() {
        let (_dir, s) = store();
        let seven = hero(&s, 7, 1, 3);
        set(&s, "UPDATE heroes SET friendship_lv = 1, friendship_score = 200");
        s.start_app_boards(ACC, &[11]).unwrap();
        // The first of two events for this level: money, +50 overflow points, and the next chat.
        s.end_friendship_event(ACC, 3, EventSource::Board(11)).unwrap();
        assert_eq!((bond(&s, seven), state(&s, 29)), ((1, 250), Some(0)));
        assert_eq!(s.load_app_boards(ACC).unwrap()[0].is_complete_event, 1);
        assert_eq!(refusal(s.end_friendship_event(ACC, 3, EventSource::Board(11))), GameError::FriendshipEventOver);
        s.start_app_chattings(ACC, &[29]).unwrap();
        s.end_friendship_event(ACC, 4, EventSource::Chat(29)).unwrap();
        assert_eq!(bond(&s, seven), (2, 300));
    }

    #[test]
    fn an_event_never_lowers_a_friendship_and_needs_its_own_chat() {
        let (_dir, s) = store();
        let seven = hero(&s, 7, 1, 3);
        set(&s, "UPDATE heroes SET friendship_lv = 5, friendship_score = 2000");
        s.start_app_chattings(ACC, &[26, 35, 61]).unwrap();
        let end = |event, from| refusal(s.end_friendship_event(ACC, event, from));
        assert_eq!(end(2, EventSource::Chat(26)), GameError::WrongFriendshipEvent);
        assert_eq!(end(0, EventSource::Chat(35)), GameError::WrongFriendshipEvent);
        assert_eq!(end(1, EventSource::Chat(9999)), GameError::UnknownChat);
        assert_eq!(end(1, EventSource::Board(9999)), GameError::UnknownBoard);
        s.end_friendship_event(ACC, 1, EventSource::Chat(26)).unwrap();
        assert_eq!(bond(&s, seven), (5, 2000));
        // The hero of this one is not there: the rest is paid.
        let paid = s.end_friendship_event(ACC, 18, EventSource::Chat(61)).unwrap();
        assert!(paid.hero_level_up_datas.unwrap().is_empty());
    }

    #[test]
    fn chats_likes_and_comments_please_once() {
        let (_dir, s) = store();
        let (seven, twelve) = (hero(&s, 7, 1, 3), hero(&s, 12, 1, 3));
        set(&s, "UPDATE heroes SET friendship_lv = 1");
        s.start_app_chattings(ACC, &[35]).unwrap();
        let friends = s.end_app_chatting(ACC, 35, Vec::new()).unwrap().1;
        assert_eq!(
            (friends[0].hero_idx, friends[0].friendship_score, friends[0].add_friendship_score),
            (seven, 25, 25)
        );
        assert!(s.end_app_chatting(ACC, 35, Vec::new()).unwrap().1.is_empty());

        assert_eq!(refusal(s.like_board(ACC, 11)), GameError::BoardNotStarted);
        s.start_app_boards(ACC, &[11]).unwrap();
        assert_eq!(s.like_board(ACC, 11).unwrap().1.unwrap().friendship_score, 40);
        let (again, friend) = s.like_board(ACC, 11).unwrap();
        assert_eq!((again.is_favorite, friend), (1, None));

        for (group, step) in [(0, 1), (1, 1), (2, 8), (9, 1)] {
            assert_eq!(refusal(s.comment_on_board(ACC, 11, group, step)), GameError::WrongComment);
        }
        let (board, friend) = s.comment_on_board(ACC, 11, 2, 7).unwrap();
        assert_eq!((board.app_board_comment_steps, board.is_favorite), (Some(vec![0, 7, 0, 0, 0, 0, 0, 0, 0, 0]), 1));
        assert_eq!((friend.unwrap().hero_idx, bond(&s, twelve)), (twelve, (1, 25)));
        assert_eq!(s.comment_on_board(ACC, 11, 2, 7).unwrap().1, None);
        // Points can overflow past Lv1 cap (200) up to the hero's overall max (2000).
        set(&s, "UPDATE heroes SET friendship_score = 1990");
        s.start_app_chattings(ACC, &[40]).unwrap();
        assert_eq!(s.end_app_chatting(ACC, 40, Vec::new()).unwrap().1[0].add_friendship_score, 10);
        assert_eq!(bond(&s, seven), (1, 2000));
    }

    fn finish(s: &NormalizedStore) -> Finished {
        s.change(ACC, finish_friendships).unwrap()
    }

    #[test]
    fn finishing_takes_friends_to_the_end_and_leaves_the_others() {
        let (_dir, s) = store();
        let (seven, twelve) = (hero(&s, 7, 1, 3), hero(&s, 12, 1, 3));
        // No friendship at all, and levels without any event that leads there.
        let (six, two) = (hero(&s, 6, 1, 3), hero(&s, 2, 1, 3));
        let gold = number(&s, GOLD);
        let done = finish(&s);
        assert_eq!((done.heroes, done.events), (2, 14));
        assert_eq!((bond(&s, seven), bond(&s, twelve)), ((5, 2000), (5, 2000)));
        assert_eq!((bond(&s, six), bond(&s, two)), ((0, 0), (0, 0)));
        let tables = chat_tables();
        let friend = |event: &i32| stage_tables().reward(tables.events[event]).unwrap().friend.unwrap().0;
        let pay = |event: &i32| stage_tables().reward(tables.events[event]).unwrap().gold;
        let ours: i64 = tables.events.keys().filter(|e| [7, 12].contains(&friend(e))).map(pay).sum();
        assert_eq!(number(&s, GOLD) - gold, ours);
        // Every event of the two is over, also in the chats of others (29 is with hero 10), and no other event is.
        for (id, chat) in tables.chats.iter().filter(|(_, c)| c.event != 0) {
            let over = state(&s, *id) == Some(EVENT_DONE);
            assert_eq!(over, [7, 12].contains(&friend(&chat.event)), "chat {id}");
        }
        // The chat after a story, a chat of the first hero, and one that waits for hero 10.
        assert_eq!((state(&s, 28), state(&s, 35), state(&s, 24)), (Some(CHAT_DONE), Some(CHAT_DONE), None));
        assert_eq!(finish(&s), Finished::default());
    }

    #[test]
    fn finishing_keeps_what_the_player_did() {
        let (_dir, s) = store();
        hero(&s, 7, 1, 3);
        s.start_app_chattings(ACC, &[21, 26]).unwrap();
        s.end_app_chatting(ACC, 21, vec![3]).unwrap();
        s.end_friendship_event(ACC, 1, EventSource::Chat(26)).unwrap();
        set(&s, "UPDATE app_chattings SET reg_time_ms = 5 WHERE table_id = 21");
        assert_eq!(finish(&s).events, 6, "the first of seven was paid already");
        let chats = s.load_app_chattings(ACC).unwrap();
        let old = chats.iter().find(|c| c.app_chatting_table_id == 21).unwrap();
        assert_eq!((old.selected_chtting_ids.clone(), old.reg_time), (Some(vec![3]), 5));
    }

    #[test]
    fn finished_posts_are_liked_and_answered() {
        let (_dir, s) = store();
        for id in chat_tables().boards.values().flat_map(|b| b.needs.iter().copied().chain([b.hero])) {
            if can_befriend(id) && number(&s, &format!("SELECT COUNT(*) FROM heroes WHERE hero_table_id = {id}")) == 0 {
                hero(&s, id, 1, 3);
            }
        }
        finish(&s);
        let boards = s.load_app_boards(ACC).unwrap();
        let eleven = boards.iter().find(|b| b.app_board_table_id == 11).unwrap();
        assert_eq!(eleven.app_board_comment_steps, Some(vec![0, 7, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!((eleven.is_favorite, eleven.is_complete_event), (1, 1));
        for board in &boards {
            let table = &chat_tables().boards[&board.app_board_table_id];
            let over = u8::from(chat_tables().events.contains_key(&table.event));
            if board.is_favorite != 0 {
                assert_eq!((board.is_started_board, board.is_complete_event), (1, over));
            }
        }
        assert_eq!(finish(&s), Finished::default());
    }

    #[test]
    fn a_damaged_or_old_save_still_opens_the_chats() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.start_app_chattings(ACC, &[26, 9999])), GameError::UnknownChat);
        assert_eq!(state(&s, 26), None, "all or nothing");
        assert_eq!(refusal(s.start_app_boards(ACC, &[9999])), GameError::UnknownBoard);
        s.start_app_chattings(ACC, &[26]).unwrap();
        s.start_app_boards(ACC, &[11]).unwrap();
        set(&s, "INSERT INTO app_chattings SELECT uid, 9999, 1, '[]', 0 FROM accounts");
        set(&s, "UPDATE app_chattings SET state = 99, selected_ids_json = 'x'");
        set(&s, "UPDATE app_boards SET comment_steps_json = '[1, 2, 3, 4, 500]'");
        let chats = s.load_app_chattings(ACC).unwrap();
        assert_eq!((chats.len(), chats[0].chatting_state), (1, 3));
        assert_eq!(
            s.load_app_boards(ACC).unwrap()[0].app_board_comment_steps,
            Some(vec![1, 2, 3, 0, 0, 0, 0, 0, 0, 0])
        );
    }
}
