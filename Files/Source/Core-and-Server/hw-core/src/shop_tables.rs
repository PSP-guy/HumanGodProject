//! What the original shops sell. `Code-Generator/build_shop_tables.py` writes the file.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize};

use crate::dto::NormalShopInfo;
use crate::mission_tables::mission_tables;
use crate::reset_clock::Reset;
use crate::storage::ledger::Good;
use crate::table::Table;

#[derive(Deserialize)]
pub struct ShopTables {
    shops: Vec<Shop>,
    #[serde(deserialize_with = "by_id")]
    shop_items: HashMap<i32, ShopItem>,
    #[serde(deserialize_with = "by_id")]
    limited_items: HashMap<i32, ShopItem>,
    #[serde(deserialize_with = "by_id")]
    packs: HashMap<i32, Pack>,
    pub monthly_pays: Vec<MonthlyPay>,
    pub accessories: HashSet<i32>,
    pub lobbies: HashSet<i32>,
    pub weapons: HashSet<i32>,
    /// Leftovers of cancelled features that the game never hands out.
    pub abandoned_items: HashSet<i32>,
}

#[derive(Deserialize)]
pub struct Shop {
    pub id: u16,
    /// The daily shop, which draws one item per slot.
    random: bool,
    pub reset: Reset,
    /// Crystals for each further refresh of the day.
    pub refresh_cash: Vec<i32>,
    /// Shop items that can appear in each slot.
    pub slots: Vec<Vec<u16>>,
}

#[derive(Deserialize)]
pub struct ShopItem {
    id: i32,
    pub good: Ware,
    /// 0 is unlimited.
    pub limit: i32,
    /// Gold, crystals or an item given in exchange. `None` is a gift.
    pub price: Option<Ware>,
}

/// Something sold for real money in the original game, free here.
#[derive(Deserialize)]
pub struct Pack {
    pub id: i32,
    effect: (u8, i32),
    pub limit: i32,
    pub reset: Reset,
    /// Only offered for a while after a contract.
    pub offer: Option<PackOffer>,
    /// Packs of one group share a limit: group id and limit.
    pub group: (i32, i32),
    pub goods: Vec<Ware>,
    /// Added to the first purchase.
    pub first: Vec<Ware>,
}

/// Hero (1) or weapon (2), its id and the hours it lasts.
#[derive(Clone, Copy, Deserialize)]
pub struct PackOffer(u8, i32, i64);

impl PackOffer {
    pub fn is_for(self, weapon: bool, id: i32) -> bool {
        self.0 == if weapon { 2 } else { 1 } && self.1 == id
    }

    pub fn duration_ms(self) -> i64 {
        self.2 * 3_600_000
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackEffect {
    None,
    MonthlyPay(u8),
    SeasonPass(i32),
    /// Needs a part of the game that does not exist yet.
    Unsupported,
}

#[derive(Deserialize)]
pub struct MonthlyPay {
    pub id: u8,
    pub now: Vec<Ware>,
    pub daily: Vec<Ware>,
}

/// One line of goods: kind, id and amount.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Ware(WareKind, i32, i32);

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WareKind {
    Item,
    Hero,
    Weapon,
    Gold,
    CashFree,
    Cash,
    Ticket,
    Accessory,
    Lobby,
}

trait HasId {
    fn id(&self) -> i32;
}

impl HasId for ShopItem {
    fn id(&self) -> i32 {
        self.id
    }
}

impl HasId for Pack {
    fn id(&self) -> i32 {
        self.id
    }
}

fn by_id<'de, D: Deserializer<'de>, T: Deserialize<'de> + HasId>(d: D) -> Result<HashMap<i32, T>, D::Error> {
    Ok(Vec::<T>::deserialize(d)?.into_iter().map(|row| (row.id(), row)).collect())
}

pub fn shop_tables() -> &'static ShopTables {
    static TABLES: Table<ShopTables> = Table::new("shop", include_str!("../data/shop_tables.json"));
    TABLES.get()
}

impl ShopTables {
    pub fn normal_shop(&self, id: u16) -> Option<&Shop> {
        self.shops.iter().find(|s| s.id == id && !s.random)
    }

    pub fn daily_shop(&self) -> &Shop {
        self.shops.iter().find(|s| s.random).expect("embedded tables are checked by tests")
    }

    pub fn shop_item(&self, id: u16) -> Option<&ShopItem> {
        self.shop_items.get(&id.into())
    }

    pub fn limited_item(&self, id: u16) -> Option<&ShopItem> {
        self.limited_items.get(&id.into())
    }

    /// The pack that a contract with this hero or weapon opens.
    pub fn offered_pack(&self, weapon: bool, id: i32) -> Option<(&Pack, PackOffer)> {
        self.packs.values().find_map(|p| p.offer.filter(|o| o.is_for(weapon, id)).map(|o| (p, o)))
    }

    pub fn pack(&self, id: i32) -> Option<&Pack> {
        self.packs.get(&id)
    }

    /// Every fixed shop the client expects, with `bought(shop, slot)` purchases.
    pub fn normal_shops(&self, bought: impl Fn(u16, usize) -> i32, now_ms: i64) -> Vec<NormalShopInfo> {
        let info = |s: &Shop| NormalShopInfo {
            reset_cnt: 0,
            reset_time: s.reset.next_ms(now_ms),
            shop_tab_type: s.id as u8,
            shop_table_id: s.id,
            buy_cnts: Some((0..s.slots.len()).map(|slot| signed_count(bought(s.id, slot))).collect()),
        };
        self.shops.iter().filter(|s| !s.random).map(info).collect()
    }
}

/// The client stores these counts in a signed byte.
pub fn signed_count(n: i32) -> i8 {
    n.clamp(0, i8::MAX.into()) as i8
}

impl Pack {
    pub fn effect(&self) -> PackEffect {
        match self.effect {
            (0, _) if !self.goods.is_empty() => PackEffect::None,
            (1, id) if shop_tables().monthly_pays.iter().any(|m| i32::from(m.id) == id) => {
                PackEffect::MonthlyPay(id as u8)
            }
            (2, id) if mission_tables().season(id).is_some() => PackEffect::SeasonPass(id),
            _ => PackEffect::Unsupported,
        }
    }
}

impl Ware {
    pub fn item(id: i32, amount: i32) -> Self {
        Self(WareKind::Item, id, amount)
    }

    /// Stage ticket kind and count when this line grants a contents ticket (1.62.0 monthly passes).
    pub fn ticket(self) -> Option<(u8, u8)> {
        match self {
            Self(WareKind::Ticket, id, amount) if amount > 0 => {
                Some((u8::try_from(id).ok()?, u8::try_from(amount).ok()?))
            }
            _ => None,
        }
    }

    /// What `times` purchases hand out. `None` for an impossible amount or for stage tickets, which
    /// only two expired event offers sold.
    pub fn times(self, times: i32) -> Option<Good> {
        let Self(kind, id, amount) = self;
        let count = amount.checked_mul(times)?;
        Some(match kind {
            WareKind::Item => Good::Item { id, count },
            WareKind::Hero => Good::Hero { id, count },
            WareKind::Weapon => Good::Weapon { id, count },
            WareKind::Gold => Good::Gold(count.into()),
            WareKind::Cash => Good::Cash(count),
            WareKind::CashFree => Good::CashFree(count),
            WareKind::Accessory => Good::Accessory { id, count },
            WareKind::Lobby => Good::Lobby(id),
            WareKind::Ticket => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ledger::validate;

    #[test]
    fn everything_on_sale_exists_in_the_game() {
        let t = shop_tables();
        assert_eq!((t.shop_items.len(), t.limited_items.len(), t.packs.len()), (37, 241, 455));
        let items = t.shop_items.values().chain(t.limited_items.values()).map(|i| i.good);
        let packs = t.packs.values().flat_map(|p| p.goods.iter().chain(&p.first)).copied();
        let monthly = t.monthly_pays.iter().flat_map(|m| m.now.iter().chain(&m.daily)).copied();
        let goods: Vec<_> = items.chain(packs).chain(monthly).filter_map(|w| w.times(1)).collect();
        assert!(goods.len() > 700);
        for good in goods {
            validate(&[good]).unwrap_or_else(|e| panic!("{good:?}: {e}"));
        }
        let limited = t.limited_items.values();
        assert!(limited.clone().all(|i| i.price.is_some()), "a free limited good means the table was misread");
        for price in t.shop_items.values().chain(limited).filter_map(|i| i.price) {
            assert!(matches!(price.times(1), Some(Good::Gold(1..) | Good::Cash(1..) | Good::Item { count: 1.., .. })));
        }
        for slot in t.shops.iter().flat_map(|s| &s.slots) {
            assert!(!slot.is_empty() && slot.iter().all(|id| t.shop_item(*id).is_some()));
        }
        assert_eq!((t.daily_shop().slots.len(), t.normal_shops(|_, _| 0, 0).len()), (10, 7));
    }

    /// The answers of the shops have no place for other kinds, so they would arrive unseen.
    #[test]
    fn shops_sell_only_what_their_answers_can_show() {
        let t = shop_tables();
        let offers = |s: &Shop| s.slots.iter().flatten().map(|id| t.shop_item(*id).unwrap().good).collect::<Vec<_>>();
        assert!(offers(t.daily_shop()).iter().all(|w| matches!(w.0, WareKind::Item)));
        let fixed = t.shops.iter().flat_map(offers).chain(t.limited_items.values().map(|i| i.good));
        let packs = t.packs.values().flat_map(|p| p.goods.iter().chain(&p.first)).copied();
        assert!(fixed.chain(packs).all(|w| !matches!(w.0, WareKind::Hero)));
        assert!(t.packs.values().all(|p| p.first.is_empty() || p.reset == Reset::Never), "a first bonus is paid once");
    }

    #[test]
    fn effects_without_an_implementation_are_not_sold() {
        let effect = |id| shop_tables().pack(id).unwrap().effect();
        assert_eq!(effect(2), PackEffect::MonthlyPay(2));
        assert_eq!(effect(302), PackEffect::MonthlyPay(3));
        assert_eq!(effect(4), PackEffect::None);
        assert_eq!(
            (effect(16), effect(207), effect(263)),
            (PackEffect::Unsupported, PackEffect::Unsupported, PackEffect::Unsupported)
        );
    }

    #[test]
    fn amounts_never_overflow() {
        assert!(Ware(WareKind::Gold, 0, 100_000).times(i32::MAX).is_none());
    }
}
