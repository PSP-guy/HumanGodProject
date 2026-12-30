//! What usable items do. `Code-Generator/build_item_tables.py` writes the file.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::growth_tables::growth_tables;
use crate::random;
use crate::shop_tables::{shop_tables, Ware};
use crate::table::Table;

/// Stat and value of each option of a stigma; zero marks an unused place.
pub type Options = [(u16, u16); 3];

#[derive(Deserialize)]
pub struct ItemTables {
    boxes: HashMap<i32, ItemBox>,
    tribute: HashMap<i32, Vec<Tribute>>,
    duplicate_heroes: HashMap<i32, (i32, i32)>,
    option_pools: Vec<Vec<StatRange>>,
    /// Number and pool of the random options; the lowest grade has none.
    stigmata: HashMap<i32, (usize, usize)>,
    lobby_items: HashMap<i32, i32>,
    name_change_items: HashSet<i32>,
}

#[derive(Deserialize, Serialize)]
pub struct ItemBox {
    pub kind: BoxKind,
    /// Only for `Tribute`.
    pub hours: i32,
    /// Opens by itself when the player gets it. Never needs a choice and never holds another box of this sort.
    pub instant: bool,
    pub goods: Vec<Ware>,
    /// Only for `Random`, one per line of goods.
    pub weights: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxKind {
    /// One line of goods by chance.
    Random,
    /// One line of goods chosen by the player.
    Select,
    /// Everything.
    Bundle,
    /// As much of each item as the tribute brings in `hours`, so it grows with the commander level.
    Tribute,
}

/// Item, minutes for one collection and amount of one collection.
#[derive(Deserialize)]
struct Tribute(i32, i32, i32);

/// Stat, weight, smallest and largest value.
#[derive(Deserialize)]
struct StatRange(u16, u32, u16, u16);

pub fn item_tables() -> &'static ItemTables {
    static TABLES: Table<ItemTables> = Table::new("item", include_str!("../data/item_tables.json"));
    TABLES.get()
}

impl ItemTables {
    pub fn boxes(&self) -> &HashMap<i32, ItemBox> {
        &self.boxes
    }

    pub fn item_box(&self, item_id: i32) -> Option<&ItemBox> {
        self.boxes.get(&item_id)
    }

    /// Amount of an item, or of gold for 0, that the tribute collects in `hours`, rounded down like the client shows it.
    pub fn tribute(&self, faith_lv: i32, item_id: i32, hours: i32) -> i32 {
        let rows = self.tribute.get(&faith_lv).map_or(&[][..], Vec::as_slice);
        let row = rows.iter().find(|r| r.0 == item_id && r.1 > 0);
        row.map_or(0, |r| hours * 60 / r.1 * r.2)
    }

    /// The item and amount that replace a hero who is already there.
    pub fn duplicate_hero(&self, hero_id: i32) -> Option<(i32, i32)> {
        self.duplicate_heroes.get(&hero_id).copied()
    }

    /// The game keeps weapons and stigmata in the same list.
    pub fn is_equipment(&self, table_id: i32) -> bool {
        self.is_stigma(table_id) || shop_tables().weapons.contains(&table_id)
    }

    pub fn is_stigma(&self, table_id: i32) -> bool {
        growth_tables().gear(table_id).is_some_and(|g| !g.is_weapon())
    }

    /// Stat and value of each random option of a new stigma; zero marks an unused place.
    /// The highest grade says 4 in the table, but the protocol has room for 3.
    pub fn roll_options(&self, table_id: i32) -> Options {
        let mut options = [(0, 0); 3];
        let count = self.stigmata.get(&table_id).map_or(0, |s| s.0.min(options.len()));
        for i in 0..count {
            options[i] = self.roll_option(table_id, &options.map(|o| o.0));
        }
        options
    }

    /// How many options a stigma has, and stat, smallest and largest value of what they can be.
    pub fn option_choices(&self, table_id: i32) -> (usize, Vec<(u16, u16, u16)>) {
        let Some(&(count, pool)) = self.stigmata.get(&table_id) else { return (0, Vec::new()) };
        let ranges = self.option_pools[pool].iter().filter(|r| r.1 > 0).map(|r| (r.0, r.2, r.3));
        (count.min(3), ranges.collect())
    }

    pub fn stigmata(&self) -> impl Iterator<Item = i32> + '_ {
        self.stigmata.keys().copied()
    }

    /// Whether a stigma can have exactly these options. The same stat may come more than once.
    pub fn options_fit(&self, table_id: i32, options: &Options) -> bool {
        let (count, choices) = self.option_choices(table_id);
        let fits = |o: &(u16, u16)| choices.iter().any(|c| c.0 == o.0 && (c.1..=c.2).contains(&o.1));
        let (used, unused) = options.split_at(count);
        count > 0 && used.iter().all(fits) && unused.iter().all(|o| *o == (0, 0))
    }

    /// One random option whose stat is not in `taken`, because a new stigma never gets the same stat twice.
    pub fn roll_option(&self, table_id: i32, taken: &[u16]) -> (u16, u16) {
        let Some(&(_, pool)) = self.stigmata.get(&table_id) else { return (0, 0) };
        let pool = &self.option_pools[pool];
        let weights = pool.iter().map(|r| if taken.contains(&r.0) { 0 } else { r.1 });
        random::weighted(weights).map_or((0, 0), |i| {
            let StatRange(stat, _, min, max) = pool[i];
            (stat, min + random::below(u64::from(max.saturating_sub(min)) + 1) as u16)
        })
    }

    /// The main menu background that an item unlocks.
    pub fn lobby_of(&self, item_id: i32) -> Option<i32> {
        self.lobby_items.get(&item_id).copied()
    }

    pub fn changes_name(&self, item_id: i32) -> bool {
        self.name_change_items.contains(&item_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_tables::tables;
    use crate::storage::ledger::{validate, Good};

    #[test]
    fn every_box_holds_things_that_exist() {
        let t = item_tables();
        assert_eq!((t.boxes.len(), t.tribute.len(), t.lobby_items.len()), (405, 60, 3));
        for (id, b) in &t.boxes {
            assert!(tables().item_name(*id).is_some() && !b.goods.is_empty(), "box {id}");
            assert_eq!(b.weights.len(), if b.kind == BoxKind::Random { b.goods.len() } else { 0 }, "box {id}");
            assert!(!b.instant || matches!(b.kind, BoxKind::Random | BoxKind::Bundle), "box {id} needs a choice");
            assert_eq!(b.hours > 0, b.kind == BoxKind::Tribute, "box {id}");
            for ware in &b.goods {
                let good = ware.times(1).unwrap();
                validate(&[good]).unwrap_or_else(|e| panic!("box {id} {good:?}: {e}"));
                if let Good::Hero { id, .. } = good {
                    assert!(t.duplicate_heroes.contains_key(&id), "a second hero {id} would vanish");
                }
                if let (true, Good::Item { id: inner, .. }) = (b.instant, good) {
                    assert!(t.item_box(inner).is_none_or(|b| !b.instant), "box {id} would leave box {inner} closed");
                }
                assert!(b.kind != BoxKind::Tribute || matches!(good, Good::Item { .. } | Good::Gold(_)));
            }
        }
        for (&hero, &(id, count)) in &t.duplicate_heroes {
            assert!(tables().hero(hero).is_some());
            validate(&[Good::Item { id, count }]).unwrap();
        }
    }

    #[test]
    fn tribute_boxes_follow_the_client_formula() {
        let t = item_tables();
        // Level 1 collects item 66 every 20 minutes, 67 every 12 hours, 240 every 6 hours, 69 never.
        assert_eq!([66, 67, 240, 69].map(|id| t.tribute(1, id, 6)), [18, 0, 1, 0]);
        assert_eq!([66, 67, 240, 69].map(|id| t.tribute(1, id, 24)), [72, 2, 4, 0]);
        assert_eq!((t.tribute(60, 69, 24), t.tribute(0, 66, 24), t.tribute(61, 66, 24)), (6, 0, 0));
        assert_eq!(t.tribute(60, 0, 12), 72_000, "gold, as the client shows it");
    }

    #[test]
    fn stigma_options_match_their_table() {
        let t = item_tables();
        for (&id, &(count, pool)) in &t.stigmata {
            assert!((1..=4).contains(&count) && t.option_pools[pool].iter().all(|r| r.2 <= r.3));
            let options = t.roll_options(id);
            let stats: HashSet<u16> = options.iter().map(|o| o.0).filter(|stat| *stat > 0).collect();
            assert_eq!(stats.len(), count.min(3), "stigma {id} has a stat twice");
            for (i, (stat, value)) in options.into_iter().enumerate() {
                let known = t.option_pools[pool].iter().any(|r| r.0 == stat && (r.2..=r.3).contains(&value));
                assert_eq!((known, stat > 0), (i < count, i < count), "stigma {id}");
            }
        }
        assert_eq!(t.roll_options(209502), [(0, 0); 3]);
        // With all stats but one taken only that one can come.
        let pool: Vec<u16> = t.option_pools[0].iter().map(|r| r.0).collect();
        assert!((0..50).all(|_| t.roll_option(120011, &pool[1..]).0 == pool[0]));
    }
}
