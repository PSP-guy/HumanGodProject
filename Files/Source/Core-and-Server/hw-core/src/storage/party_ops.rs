//! Parties: members, places, and the skills and equipment the protagonist uses in each of them.

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::{HeroData, HeroPartyData, InheritanceChangeEquipData};
use crate::game_error::GameError;
use crate::game_tables::{tables, PROTAGONIST};
use crate::growth_tables::growth_tables;
use crate::storage::gear_ops::owned_gear;
use crate::storage::hero_ops::load_heroes;
use crate::storage::{byte, now_ms, NormalizedStore};

/// Limits of the client.
const MAX_PARTIES: i8 = 8;
const MAX_NAME: usize = 20;
const MAX_POSITION: u8 = 10;
/// The client never deletes this party and falls back to it.
const FIRST_PARTY: i8 = 1;

/// Hero and position of each of the eight party slots. Positions count from 1; 0 is an empty slot.
pub fn party_slots(p: &mut HeroPartyData) -> [(&mut i64, &mut u8); 8] {
    [
        (&mut p.hero_slot1, &mut p.position_slot1),
        (&mut p.hero_slot2, &mut p.position_slot2),
        (&mut p.hero_slot3, &mut p.position_slot3),
        (&mut p.hero_slot4, &mut p.position_slot4),
        (&mut p.hero_slot5, &mut p.position_slot5),
        (&mut p.hero_slot6, &mut p.position_slot6),
        (&mut p.hero_slot7, &mut p.position_slot7),
        (&mut p.hero_slot8, &mut p.position_slot8),
    ]
}

/// Skills of the protagonist: four active ones, then four passive ones.
fn skill_slots(p: &mut HeroPartyData) -> [&mut i32; 8] {
    [
        &mut p.active_skill_slot1,
        &mut p.active_skill_slot2,
        &mut p.active_skill_slot3,
        &mut p.active_skill_slot4,
        &mut p.passive_skill_slot1,
        &mut p.passive_skill_slot2,
        &mut p.passive_skill_slot3,
        &mut p.passive_skill_slot4,
    ]
}
const ACTIVE_SKILLS: usize = 4;

/// Stigmata of the protagonist, for the places 1 to 4.
pub fn gear_slots(p: &mut HeroPartyData) -> [&mut i64; 4] {
    [&mut p.equip_slot1, &mut p.equip_slot2, &mut p.equip_slot3, &mut p.equip_slot4]
}

fn is_attack(skill: i32) -> bool {
    growth_tables().party_skills.get(&skill).is_some_and(|(_, attack)| *attack)
}

fn knows(protagonist: &HeroData, skill: i32) -> bool {
    protagonist.hero_skill_datas.iter().flatten().flatten().any(|s| s.skill_table_id == skill)
}

/// Gives heroes without a place a free one.
fn fill_positions(party: &mut HeroPartyData) {
    let mut taken: HashSet<u8> = party_slots(party).iter().map(|(_, position)| **position).collect();
    for (hero, position) in party_slots(party) {
        if *hero != 0 && *position == 0 {
            *position = (1..=MAX_POSITION).find(|p| taken.insert(*p)).unwrap_or(0);
        }
    }
}

/// Every party needs somebody who can lead it, and the protagonist needs a normal attack.
fn complete_party(party: &mut HeroPartyData, protagonist: &HeroData, leaders: &HashSet<i64>) {
    let idx = protagonist.hero_idx;
    if !party_slots(party).iter().any(|(hero, _)| leaders.contains(hero)) {
        let slots = party_slots(party);
        let free = slots.iter().position(|(hero, _)| **hero == 0).unwrap_or(slots.len() - 1);
        *slots[free].0 = idx;
        fill_positions(party);
    }
    let skills = skill_slots(party);
    if !skills[..ACTIVE_SKILLS].iter().any(|s| is_attack(**s)) {
        let mut known = protagonist.hero_skill_datas.iter().flatten().flatten().map(|s| s.skill_table_id);
        let free = skills[..ACTIVE_SKILLS].iter().position(|s| **s == 0).unwrap_or(0);
        *skills[free] = known.find(|s| is_attack(*s)).unwrap_or(*skills[free]);
    }
}

/// All parties, ready for the client.
pub(super) fn load_parties(conn: &Connection, uid: i64) -> Result<Vec<HeroPartyData>> {
    let heroes = load_heroes(conn, uid, None)?;
    let leaders = leaders(&heroes);
    let protagonist = heroes.iter().find(|h| h.hero_table_id == PROTAGONIST);

    let mut members = conn.prepare(
        "SELECT hero_idx, position FROM party_heroes WHERE uid = ?1 AND party_id = ?2 ORDER BY slot LIMIT 8",
    )?;
    let mut skills = conn.prepare("SELECT slot, skill_id FROM party_skills WHERE uid = ?1 AND party_id = ?2")?;
    let mut gear = conn.prepare("SELECT slot, inheritance_idx FROM party_gear WHERE uid = ?1 AND party_id = ?2")?;
    let mut parties =
        conn.prepare("SELECT party_id, party_name, protect_hero FROM parties WHERE uid = ?1 ORDER BY party_id")?;
    let parties = parties.query_map([uid], |r| {
        let party_id = r.get::<_, i64>(0)?.clamp(1, i8::MAX.into()) as i8;
        let mut party = HeroPartyData { party_id, party_name: Some(r.get(1)?), ..Default::default() };
        let of_party = params![uid, party_id];
        // The slots move up when a hero is gone, so the list has no gaps.
        let found = members.query_map(of_party, |r| Ok((r.get(0)?, byte(r, 1)?)))?;
        for (slot, row) in party_slots(&mut party).into_iter().zip(found) {
            (*slot.0, *slot.1) = row?;
        }
        for row in skills.query_map(of_party, |r| Ok((byte(r, 0)?.into(), r.get(1)?)))? {
            let (slot, skill) = row?;
            if let Some(place) = skill_slots(&mut party).into_iter().nth(slot) {
                *place = skill;
            }
        }
        for row in gear.query_map(of_party, |r| Ok((byte(r, 0)?.into(), r.get(1)?)))? {
            let (slot, idx) = row?;
            if let Some(place) = gear_slots(&mut party).into_iter().nth(slot) {
                *place = idx;
            }
        }
        if let Some(protagonist) = protagonist {
            complete_party(&mut party, protagonist, &leaders);
        }
        // The client reads the hero at this index without a check.
        let protected: i64 = r.get(2)?;
        let index = party_slots(&mut party).iter().position(|(hero, _)| **hero == protected && protected != 0);
        party.protect_target_slot_idx = index.unwrap_or(0) as u8;
        Ok(party)
    })?;
    Ok(parties.collect::<rusqlite::Result<_>>()?)
}

/// Who can lead a party: the protagonist, or a demigod in his place. A hero of a mod that is off cannot.
fn leaders(heroes: &[HeroData]) -> HashSet<i64> {
    let is_demigod = |h: &HeroData| h.hero_demi_god_data.iter().flatten().flatten().next().is_some();
    let known = heroes.iter().filter(|h| tables().hero(h.hero_table_id).is_some());
    known.filter(|h| h.hero_table_id == PROTAGONIST || is_demigod(h)).map(|h| h.hero_idx).collect()
}

/// Members in order. Heroes that a story only lends have no index above 0 and are not saved.
fn check_members(party: &mut HeroPartyData, owned: &HashSet<i64>, leaders: &HashSet<i64>) -> Result<(), GameError> {
    let (mut heroes, mut positions) = (HashSet::new(), HashSet::new());
    for (hero, position) in party_slots(party) {
        if *hero <= 0 {
            (*hero, *position) = (0, 0);
            continue;
        }
        if !owned.contains(hero) {
            return Err(GameError::UnknownPartyHero);
        }
        if !heroes.insert(*hero) {
            return Err(GameError::RepeatedPartyHero);
        }
        if *position > MAX_POSITION {
            return Err(GameError::WrongPosition);
        }
        if *position != 0 && !positions.insert(*position) {
            return Err(GameError::RepeatedPosition);
        }
    }
    if heroes.is_disjoint(leaders) {
        return Err(GameError::PartyWithoutProtagonist);
    }
    fill_positions(party);
    Ok(())
}

fn check_skills(party: &mut HeroPartyData, protagonist: &HeroData) -> Result<(), GameError> {
    let (mut used, mut trees, mut attack) = (HashSet::new(), HashSet::new(), false);
    for (slot, skill) in skill_slots(party).into_iter().enumerate().filter(|(_, skill)| **skill != 0) {
        let row = growth_tables().party_skills.get(skill).filter(|_| knows(protagonist, *skill));
        let &(tree, is_attack) = row.ok_or(GameError::UnknownPartySkill)?;
        match (slot < ACTIVE_SKILLS, tree) {
            (true, Some(_)) => return Err(GameError::NotAnActiveSkill),
            (false, None) => return Err(GameError::NotAPassiveSkill),
            _ => {}
        }
        if !used.insert(*skill) {
            return Err(GameError::RepeatedPartySkill);
        }
        trees.extend(tree);
        attack |= is_attack;
    }
    if trees.len() > 1 {
        return Err(GameError::MixedPassiveTrees);
    }
    if !attack {
        return Err(GameError::NoNormalAttack);
    }
    Ok(())
}

fn check_party_gear(tx: &Transaction, uid: i64, party: &mut HeroPartyData, protagonist: i64) -> Result<()> {
    for (slot, idx) in gear_slots(party).into_iter().enumerate().filter(|(_, idx)| **idx != 0) {
        let (gear, row) = owned_gear(tx, uid, *idx).map_err(|_| GameError::UnknownPartyGear)?;
        if row.is_weapon() || usize::from(row.sub) != slot + 1 {
            return Err(GameError::WrongPartyGearSlot.into());
        }
        if gear.hero_idx != 0 && gear.hero_idx != protagonist {
            return Err(GameError::GearWorn.into());
        }
    }
    Ok(())
}

fn save_party(tx: &Transaction, uid: i64, party: &mut HeroPartyData) -> Result<()> {
    let id = party.party_id;
    let protected = usize::from(party.protect_target_slot_idx);
    // The index counts the heroes, not the slots.
    let heroes: Vec<(i64, u8)> = party_slots(party)
        .into_iter()
        .filter(|(hero, _)| **hero != 0)
        .map(|(hero, position)| (*hero, *position))
        .collect();
    tx.execute(
        "INSERT INTO parties (uid, party_id, party_name, protect_hero) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(uid, party_id) DO UPDATE SET party_name = excluded.party_name, protect_hero = excluded.protect_hero",
        params![uid, id, party.party_name.as_deref().unwrap_or(""), heroes.get(protected).map_or(0, |h| h.0)],
    )?;
    for table in ["party_heroes", "party_skills", "party_gear"] {
        tx.execute(&format!("DELETE FROM {table} WHERE uid = ?1 AND party_id = ?2"), params![uid, id])?;
    }
    for (slot, (hero, position)) in (0_i64..).zip(heroes) {
        tx.execute("INSERT INTO party_heroes VALUES (?1, ?2, ?3, ?4, ?5)", params![uid, id, slot, hero, position])?;
    }
    for (slot, skill) in (0_i64..).zip(skill_slots(party)).filter(|(_, skill)| **skill != 0) {
        tx.execute("INSERT INTO party_skills VALUES (?1, ?2, ?3, ?4)", params![uid, id, slot, *skill])?;
    }
    for (slot, idx) in (0_i64..).zip(gear_slots(party)).filter(|(_, idx)| **idx != 0) {
        tx.execute("INSERT INTO party_gear VALUES (?1, ?2, ?3, ?4)", params![uid, id, slot, *idx])?;
    }
    Ok(())
}

/// Runs a change of the parties and tells which equipment the protagonist put on or took off with it.
fn with_gear_changes<T>(
    tx: &Transaction,
    uid: i64,
    work: impl FnOnce() -> Result<T>,
) -> Result<(T, Vec<InheritanceChangeEquipData>)> {
    let worn = || -> Result<BTreeMap<i64, u8>> {
        let mut stmt = tx.prepare_cached("SELECT inheritance_idx, slot + 2 FROM party_gear WHERE uid = ?1")?;
        let rows = stmt.query_map([uid], |r| Ok((r.get(0)?, byte(r, 1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let before = worn()?;
    let done = work()?;
    let after = worn()?;
    let off = before.keys().filter(|idx| !after.contains_key(idx)).map(|idx| (*idx, 0));
    let on = after.iter().filter(|(idx, _)| !before.contains_key(idx)).map(|(idx, slot)| (*idx, *slot));
    let changes =
        off.chain(on).map(|(inheritance_idx, equip_slot)| InheritanceChangeEquipData { inheritance_idx, equip_slot });
    Ok((done, changes.collect()))
}

/// Parties as they are saved now, and equipment that changed hands.
pub type PartyChange = (Vec<HeroPartyData>, Vec<InheritanceChangeEquipData>);

impl NormalizedStore {
    /// Saves new and changed parties, all or none. `take_off` is equipment that leaves every party; 0 = none.
    pub fn set_parties(&self, account_id: &str, take_off: i64, parties: Vec<HeroPartyData>) -> Result<PartyChange> {
        self.change(account_id, |tx, uid| {
            if parties.is_empty() && take_off == 0 {
                return Err(GameError::PartyUnchanged.into());
            }
            let heroes = load_heroes(tx, uid, None)?;
            let owned: HashSet<i64> = heroes.iter().map(|h| h.hero_idx).collect();
            let leaders = leaders(&heroes);
            let protagonist =
                heroes.iter().find(|h| h.hero_table_id == PROTAGONIST).ok_or(GameError::PartyWithoutProtagonist)?;
            let mut touched = Vec::new();
            let ((), gear) = with_gear_changes(tx, uid, || {
                for mut party in parties {
                    let id = party.party_id;
                    if !(FIRST_PARTY..=MAX_PARTIES).contains(&id) {
                        return Err(GameError::TooManyParties.into());
                    }
                    if touched.contains(&id) {
                        return Err(GameError::WrongParty.into());
                    }
                    // The client counts like C#.
                    if party.party_name.as_deref().unwrap_or("").encode_utf16().count() > MAX_NAME {
                        return Err(GameError::PartyNameTooLong.into());
                    }
                    check_members(&mut party, &owned, &leaders)?;
                    check_skills(&mut party, protagonist)?;
                    check_party_gear(tx, uid, &mut party, protagonist.hero_idx)?;
                    save_party(tx, uid, &mut party)?;
                    touched.push(id);
                }
                if take_off != 0 {
                    owned_gear(tx, uid, take_off).map_err(|_| GameError::UnknownPartyGear)?;
                    let sql = "DELETE FROM party_gear WHERE uid = ?1 AND inheritance_idx = ?2 RETURNING party_id";
                    for id in tx.prepare(sql)?.query_map([uid, take_off], |r| r.get(0))? {
                        touched.push(id?);
                    }
                }
                Ok(())
            })?;
            let mut saved = load_parties(tx, uid)?;
            saved.retain(|p| touched.contains(&p.party_id));
            Ok((saved, gear))
        })
    }

    /// Deletes a party and returns the active one. The first party stays. Repeating it is fine, so a client
    /// that missed the answer cannot get stuck.
    pub fn delete_party(&self, account_id: &str, party_id: i8) -> Result<(u8, Vec<InheritanceChangeEquipData>)> {
        self.change(account_id, |tx, uid| {
            if party_id <= FIRST_PARTY {
                return Err(GameError::WrongParty.into());
            }
            let (active, gear) = with_gear_changes(tx, uid, || {
                tx.execute("DELETE FROM parties WHERE uid = ?1 AND party_id = ?2", params![uid, party_id])?;
                tx.execute(
                    "UPDATE accounts SET active_party_id = ?1 WHERE uid = ?2 AND active_party_id = ?3",
                    params![FIRST_PARTY, uid, party_id],
                )?;
                Ok(tx.query_row("SELECT active_party_id FROM accounts WHERE uid = ?1", [uid], |r| byte(r, 0))?)
            })?;
            Ok((active, gear))
        })
    }

    pub fn set_active_party(&self, account_id: &str, party_id: u8) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let changed = tx.execute(
                "UPDATE accounts SET active_party_id = ?1, updated_at_ms = ?2
                 WHERE uid = ?3 AND EXISTS (SELECT 1 FROM parties WHERE uid = ?3 AND party_id = ?1)",
                params![party_id, now_ms(), uid],
            )?;
            if changed == 0 {
                return Err(GameError::UnknownParty.into());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn parties(s: &NormalizedStore) -> Vec<HeroPartyData> {
        s.load_account_bundle(ACC).unwrap().parties
    }

    /// The first party of a new save under another number.
    fn party(s: &NormalizedStore, party_id: i8, heroes: &[(i64, u8)]) -> HeroPartyData {
        let mut party = HeroPartyData { party_id, ..parties(s).remove(0) };
        for ((slot, place), (hero, position)) in party_slots(&mut party).into_iter().skip(1).zip(heroes) {
            (*slot, *place) = (*hero, *position);
        }
        party
    }

    fn saved(s: &NormalizedStore, id: i8) -> HeroPartyData {
        parties(s).into_iter().find(|p| p.party_id == id).unwrap()
    }

    fn learn(s: &NormalizedStore, skills: &[i32]) {
        for skill in skills {
            set(s, &format!("INSERT INTO hero_skills VALUES ({}, {skill}, 1)", protagonist(s)));
        }
    }

    /// A stigma for the place.
    fn stigma(s: &NormalizedStore, place: u8) -> i64 {
        weapon(s, [0, 110011, 110012, 110013, 110014][usize::from(place)])
    }

    #[test]
    fn a_new_save_can_attack() {
        let (_dir, s) = store();
        let p = parties(&s).remove(0);
        assert_eq!((p.hero_slot1, p.position_slot1, p.active_skill_slot1), (protagonist(&s), 1, 10461));
        let same = s.set_parties(ACC, 0, vec![p.clone()]).unwrap();
        assert_eq!(same, (vec![p], vec![]), "what the client got must be accepted again");
    }

    #[test]
    fn a_party_is_kept_as_sent() {
        let (_dir, s) = store();
        let (a, b) = (hero(&s, 2, 1, 3), hero(&s, 7, 1, 5));
        let party = HeroPartyData {
            party_name: Some("二队".into()),
            protect_target_slot_idx: 2,
            ..party(&s, 2, &[(a, 8), (b, 10)])
        };
        assert_eq!(s.set_parties(ACC, 0, vec![party.clone()]).unwrap().0, std::slice::from_ref(&party));
        assert_eq!(parties(&s).len(), 2);
        assert_eq!(saved(&s, 2), party);
    }

    #[test]
    fn a_demigod_can_take_the_place_of_the_protagonist() {
        let (_dir, s) = store();
        let seven = hero(&s, 7, 1, 5);
        let mut alone = party(&s, 1, &[]);
        (alone.hero_slot1, alone.position_slot1) = (seven, 1);
        let send = || s.set_parties(ACC, 0, vec![alone.clone()]);
        assert_eq!(refusal(send()), GameError::PartyWithoutProtagonist);
        set(&s, &format!("UPDATE heroes SET demigod_group = 1, demigod_skill = 10961, demigod_skill_lv = 5 WHERE hero_idx = {seven}"));
        assert_eq!(send().unwrap().0, std::slice::from_ref(&alone));
        assert_eq!(saved(&s, 1), alone);
        set(&s, "UPDATE heroes SET demigod_group = 0");
        let mut led = saved(&s, 1);
        assert!(party_slots(&mut led).iter().any(|(hero, _)| **hero == protagonist(&s)), "he comes back");
    }

    #[test]
    fn a_ninth_party_is_refused() {
        let (_dir, s) = store();
        for id in 2..=8 {
            s.set_parties(ACC, 0, vec![party(&s, id, &[])]).unwrap();
        }
        for id in [9, 0, -1] {
            assert_eq!(refusal(s.set_parties(ACC, 0, vec![party(&s, id, &[])])), GameError::TooManyParties);
        }
        assert_eq!(parties(&s).len(), 8);
    }

    #[test]
    fn broken_parties_change_nothing() {
        let (_dir, s) = store();
        let (a, b) = (hero(&s, 2, 1, 3), hero(&s, 7, 1, 5));
        let before = parties(&s);
        let no_main = HeroPartyData { hero_slot1: 0, ..party(&s, 1, &[(a, 2)]) };
        for (bad, error) in [
            (no_main, GameError::PartyWithoutProtagonist),
            (party(&s, 1, &[(a, 2), (a, 3)]), GameError::RepeatedPartyHero),
            (party(&s, 1, &[(999, 2)]), GameError::UnknownPartyHero),
            (party(&s, 1, &[(a, 1)]), GameError::RepeatedPosition),
            (party(&s, 1, &[(a, 11)]), GameError::WrongPosition),
        ] {
            let good = party(&s, 2, &[(b, 5)]);
            assert_eq!(refusal(s.set_parties(ACC, 0, vec![good, bad])), error);
        }
        let twice = vec![party(&s, 1, &[(a, 2)]), party(&s, 1, &[(b, 2)])];
        assert_eq!(refusal(s.set_parties(ACC, 0, twice)), GameError::WrongParty);
        assert_eq!(refusal(s.set_parties(ACC, 0, vec![])), GameError::PartyUnchanged);
        assert_eq!(parties(&s), before);
    }

    #[test]
    fn a_hero_without_a_place_gets_a_free_one() {
        let (_dir, s) = store();
        let (a, b) = (hero(&s, 2, 1, 3), hero(&s, 7, 1, 5));
        let p = s.set_parties(ACC, 0, vec![party(&s, 1, &[(a, 0), (-5, 3), (b, 2)])]).unwrap().0.remove(0);
        assert_eq!((p.hero_slot2, p.position_slot2), (a, 3));
        assert_eq!((p.hero_slot3, p.position_slot3, p.hero_slot4), (b, 2, 0), "the lent hero leaves no gap");
    }

    #[test]
    fn the_protected_hero_stays_the_same_hero() {
        let (_dir, s) = store();
        let (a, b, merc) = (hero(&s, 2, 1, 3), hero(&s, 7, 1, 5), hero(&s, 501, 1, 3));
        let sent = HeroPartyData { protect_target_slot_idx: 3, ..party(&s, 1, &[(a, 2), (merc, 3), (b, 4)]) };
        s.set_parties(ACC, 0, vec![sent.clone()]).unwrap();
        let left = s.retire_heroes(ACC, &[merc]).unwrap().parties.remove(0);
        assert_eq!((left.hero_slot3, left.position_slot3, left.protect_target_slot_idx), (b, 4, 2));

        let gone = HeroPartyData { protect_target_slot_idx: 7, ..party(&s, 1, &[(a, 2)]) };
        assert_eq!(s.set_parties(ACC, 0, vec![gone]).unwrap().0[0].protect_target_slot_idx, 0);
    }

    #[test]
    fn names_have_twenty_letters() {
        let (_dir, s) = store();
        let named = |name: &str| HeroPartyData { party_name: Some(name.into()), ..party(&s, 1, &[]) };
        for name in ["", &"护".repeat(20), &"😀".repeat(10)] {
            assert_eq!(s.set_parties(ACC, 0, vec![named(name)]).unwrap().0[0].party_name.as_deref(), Some(name));
        }
        for name in ["护".repeat(21), "😀".repeat(11)] {
            assert_eq!(refusal(s.set_parties(ACC, 0, vec![named(&name)])), GameError::PartyNameTooLong);
        }
        let none = HeroPartyData { party_name: None, ..party(&s, 1, &[]) };
        assert_eq!(s.set_parties(ACC, 0, vec![none]).unwrap().0[0].party_name.as_deref(), Some(""));
    }

    #[test]
    fn the_protagonist_needs_skills_that_fit() {
        let (_dir, s) = store();
        // Two active ones, two of tree 4 and one of tree 3.
        learn(&s, &[10477, 10478, 10545, 10547, 10526]);
        let with = |active: [i32; 3], passive: [i32; 2]| HeroPartyData {
            active_skill_slot1: active[0],
            active_skill_slot2: active[1],
            active_skill_slot3: active[2],
            passive_skill_slot1: passive[0],
            passive_skill_slot2: passive[1],
            ..party(&s, 1, &[])
        };
        let good = with([10461, 10477, 10478], [10545, 10547]);
        assert_eq!(s.set_parties(ACC, 0, vec![good.clone()]).unwrap().0, std::slice::from_ref(&good));
        for (bad, error) in [
            (with([0, 10477, 10478], [0, 0]), GameError::NoNormalAttack),
            (with([10461, 10477, 10477], [0, 0]), GameError::RepeatedPartySkill),
            (with([10461, 10545, 0], [0, 0]), GameError::NotAnActiveSkill),
            (with([10461, 0, 0], [10477, 0]), GameError::NotAPassiveSkill),
            (with([10461, 0, 0], [10545, 10526]), GameError::MixedPassiveTrees),
            (with([10461, 10474, 0], [0, 0]), GameError::UnknownPartySkill),
            (with([10461, 1, 0], [0, 0]), GameError::UnknownPartySkill),
        ] {
            assert_eq!(refusal(s.set_parties(ACC, 0, vec![bad])), error);
        }
        assert_eq!(saved(&s, 1), good);
    }

    #[test]
    fn the_protagonist_wears_gear_per_party() {
        let (_dir, s) = store();
        let (one, two, other) = (stigma(&s, 1), stigma(&s, 2), stigma(&s, 1));
        let sword = weapon(&s, 209502);
        let with = |id, a, b| HeroPartyData { equip_slot1: a, equip_slot2: b, ..party(&s, id, &[]) };
        let on = |inheritance_idx, equip_slot| InheritanceChangeEquipData { inheritance_idx, equip_slot };

        assert_eq!(s.set_parties(ACC, 0, vec![with(1, one, two)]).unwrap().1, [on(one, 2), on(two, 3)]);
        assert_eq!(s.set_parties(ACC, 0, vec![with(2, one, 0)]).unwrap().1, [], "the same piece in two parties");
        assert_eq!(s.set_parties(ACC, 0, vec![with(1, other, 0)]).unwrap().1, [on(two, 0), on(other, 2)]);
        let worn = s.load_account_bundle(ACC).unwrap().weapons.into_iter().find(|w| w.data.inheritance_idx == one);
        let worn = worn.unwrap();
        assert_eq!((worn.hero_idx, worn.data.equip_slot), (protagonist(&s), 2));

        for (bad, error) in [
            (with(1, two, 0), GameError::WrongPartyGearSlot),
            (with(1, sword, 0), GameError::WrongPartyGearSlot),
            (with(1, 999, 0), GameError::UnknownPartyGear),
        ] {
            assert_eq!(refusal(s.set_parties(ACC, 0, vec![bad])), error);
        }
        assert_eq!(refusal(s.disassemble_gear(ACC, &[one])), GameError::GearWorn);
        let guard = hero(&s, 2, 1, 3);
        assert_eq!(refusal(s.equip_gear(ACC, guard, &[(one, 2)])), GameError::GearWorn);
        s.equip_gear(ACC, guard, &[(two, 3)]).unwrap();
        assert_eq!(refusal(s.set_parties(ACC, 0, vec![with(1, one, two)])), GameError::GearWorn);
    }

    #[test]
    fn taking_gear_off_empties_every_party() {
        let (_dir, s) = store();
        let (one, two) = (stigma(&s, 1), stigma(&s, 2));
        for id in [1, 2] {
            s.set_parties(ACC, 0, vec![HeroPartyData { equip_slot1: one, equip_slot2: two, ..party(&s, id, &[]) }])
                .unwrap();
        }
        let (changed, gear) = s.set_parties(ACC, one, vec![]).unwrap();
        assert_eq!(
            changed.iter().map(|p| (p.party_id, p.equip_slot1, p.equip_slot2)).collect::<Vec<_>>(),
            [(1, 0, two), (2, 0, two)]
        );
        assert_eq!(gear, [InheritanceChangeEquipData { inheritance_idx: one, equip_slot: 0 }]);
        assert_eq!(s.set_parties(ACC, one, vec![]).unwrap(), (vec![], vec![]), "a repeated request is fine");
        assert_eq!(refusal(s.set_parties(ACC, 999, vec![])), GameError::UnknownPartyGear);
        s.disassemble_gear(ACC, &[one]).unwrap();
    }

    #[test]
    fn a_deleted_party_leaves_nothing_behind() {
        let (_dir, s) = store();
        let one = stigma(&s, 1);
        let guard = hero(&s, 2, 1, 3);
        for id in [2, 3] {
            let equip_slot1 = if id == 2 { one } else { 0 };
            s.set_parties(ACC, 0, vec![HeroPartyData { equip_slot1, ..party(&s, id, &[(guard, 2)]) }]).unwrap();
        }
        s.set_active_party(ACC, 3).unwrap();
        let off = InheritanceChangeEquipData { inheritance_idx: one, equip_slot: 0 };
        assert_eq!(s.delete_party(ACC, 2).unwrap(), (3, vec![off]));
        assert_eq!(s.delete_party(ACC, 2).unwrap(), (3, vec![]), "a repeated request is fine");
        assert_eq!(s.delete_party(ACC, 3).unwrap(), (1, vec![]), "the active one falls back to the first");
        for id in [1, 0, -3] {
            assert_eq!(refusal(s.delete_party(ACC, id)), GameError::WrongParty);
        }
        assert_eq!(parties(&s).len(), 1);
        s.set_parties(ACC, 0, vec![party(&s, 2, &[])]).unwrap();
        assert_eq!((saved(&s, 2).hero_slot2, saved(&s, 2).equip_slot1), (0, 0));
    }

    #[test]
    fn only_existing_parties_can_be_active() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.set_active_party(ACC, 2)), GameError::UnknownParty);
        s.set_parties(ACC, 0, vec![party(&s, 2, &[])]).unwrap();
        for _ in 0..2 {
            s.set_active_party(ACC, 2).unwrap();
        }
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.active_party_id, 2);
    }

    #[test]
    fn old_parties_keep_their_heroes() {
        let (_dir, s) = store();
        let (main, a, b) = (protagonist(&s), hero(&s, 2, 1, 3), hero(&s, 7, 1, 5));
        for slot in 1..=6 {
            set(&s, &format!("ALTER TABLE parties ADD COLUMN hero_slot{slot} INTEGER NOT NULL DEFAULT 0"));
        }
        set(&s, &format!(
            "DROP TABLE party_heroes; DROP TABLE party_skills; DROP TABLE party_gear;
             ALTER TABLE parties DROP COLUMN protect_hero;
             UPDATE parties SET party_name = 'Team 1', hero_slot1 = {main}, hero_slot2 = {a}, hero_slot3 = {a}, hero_slot4 = 999, hero_slot6 = {b};
             PRAGMA user_version = 6;"
        ));
        let s = NormalizedStore::open(s.db_path()).unwrap();
        let p = parties(&s).remove(0);
        assert_eq!([p.hero_slot1, p.hero_slot2, p.hero_slot3, p.hero_slot4], [main, a, b, 0]);
        assert_eq!([p.position_slot1, p.position_slot2, p.position_slot3], [1, 2, 6]);
        assert_eq!((p.party_name.as_deref(), p.active_skill_slot1), (Some(""), 10461));
    }
}
