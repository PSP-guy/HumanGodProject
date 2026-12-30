//! A save in a temporary folder for the unit tests of the storage modules.

use std::cell::Cell;
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Result;
use rusqlite::params;

use crate::dto::HeroData;
use crate::game_error::GameError;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::NormalizedStore;

pub const ACC: &str = "tester";

thread_local! {
    /// What `now_ms` says in this test instead of the real time.
    pub static CLOCK: Cell<Option<i64>> = const { Cell::new(None) };
}

pub struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn store() -> (Dir, NormalizedStore) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("hw_store_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let dir = Dir(std::env::temp_dir().join(name));
    let _ = std::fs::remove_dir_all(&dir.0);
    let store = NormalizedStore::open(dir.0.join("t.db")).unwrap();
    (dir, store)
}

pub fn grant(s: &NormalizedStore, good: Good) -> Changes {
    s.change(ACC, |tx, uid| ledger::grant(tx, uid, &[good])).unwrap()
}

/// Puts items into the bag and returns their index.
pub fn give(s: &NormalizedStore, id: i32, count: i32) -> i64 {
    grant(s, Good::Item { id, count }).items[0].item_idx
}

/// A new hero at the given level and rarity. The protagonist reaches the same level at least.
pub fn hero(s: &NormalizedStore, id: i32, lv: u8, rarity: u8) -> i64 {
    let idx = grant(s, Good::Hero { id, count: 1 }).heroes[0].hero_idx;
    s.connect()
        .unwrap()
        .execute("UPDATE heroes SET lv = ?1, rarity_level = ?2 WHERE hero_idx = ?3", params![lv, rarity, idx])
        .unwrap();
    s.connect().unwrap().execute("UPDATE heroes SET lv = MAX(lv, ?1) WHERE hero_table_id = 1", params![lv]).unwrap();
    idx
}

pub fn weapon(s: &NormalizedStore, id: i32) -> i64 {
    grant(s, Good::Weapon { id, count: 1 }).weapons[0].inheritance_idx
}

pub fn protagonist(s: &NormalizedStore) -> i64 {
    s.load_account_bundle(ACC).unwrap().heroes.iter().find(|h| h.hero_table_id == 1).unwrap().hero_idx
}

pub fn saved_hero(s: &NormalizedStore, idx: i64) -> HeroData {
    s.load_account_bundle(ACC).unwrap().heroes.into_iter().find(|h| h.hero_idx == idx).unwrap()
}

pub fn count_of(s: &NormalizedStore, id: i32) -> i32 {
    let bag = s.load_account_bundle(ACC).unwrap().items;
    bag.iter().find(|i| i.item_table_id == id).map_or(0, |i| i.count)
}

pub fn set(s: &NormalizedStore, sql: &str) {
    s.connect().unwrap().execute_batch(sql).unwrap();
}

pub fn refusal<T: Debug>(r: Result<T>) -> GameError {
    *r.unwrap_err().downcast_ref::<GameError>().unwrap()
}
