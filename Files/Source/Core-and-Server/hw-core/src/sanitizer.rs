//! Builds the login data from the save. The client stops on a white screen or crashes when this data
//! points at something that does not exist, so every reference is checked here (E20).

use std::collections::HashSet;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::dto::*;
use crate::game_tables::{tables, PROTAGONIST};
use crate::growth_tables::growth_tables;
use crate::item_tables::item_tables;
use crate::reset_clock::{day_number, day_start_ms};
use crate::storage::mission_ops::{MissionState, PointState};
use crate::storage::party_ops::{gear_slots, party_slots};
use crate::storage::stage_ops::StageState;
use crate::storage::{now_ms, AccountBundle, AccountRecord, OwnedWeapon};

/// `ErrorCodeType.OK` of the client.
pub const ERROR_CODE_OK: i32 = 200;
/// The main menu background every account owns.
const DEFAULT_LOBBY_BG: u16 = 10;

/// The change lists stay null: null means "nothing changed" to the client.
pub fn ok_result() -> Option<Box<ResponseResult>> {
    result(true, ERROR_CODE_OK)
}

pub fn error_result(code: i32) -> Option<Box<ResponseResult>> {
    result(false, code)
}

fn result(ok: bool, error_code: i32) -> Option<Box<ResponseResult>> {
    static SEQ: AtomicI32 = AtomicI32::new(1);
    Some(Box::new(ResponseResult {
        result: ok,
        error_code,
        seq: SEQ.fetch_add(1, Ordering::Relaxed) & i32::MAX,
        ..Default::default()
    }))
}

fn boxed<T>(rows: impl IntoIterator<Item = T>) -> Option<Vec<Option<Box<T>>>> {
    Some(rows.into_iter().map(|r| Some(Box::new(r))).collect())
}

/// The game lets nobody put on what is not in this list, whether it costs something or not.
fn own_free_skins(skins: &mut Vec<HeroSkinData>, heroes: &[HeroData], free: &[(u16, i32)]) {
    let known: HashSet<(i64, u16)> = skins.iter().map(|s| (s.hero_idx, s.skin_table_id)).collect();
    for (skin_table_id, hero_table_id) in free {
        let of_hero = heroes.iter().filter(|h| h.hero_table_id == *hero_table_id);
        let new = of_hero.filter(|h| !known.contains(&(h.hero_idx, *skin_table_id)));
        skins.extend(new.map(|h| HeroSkinData { hero_idx: h.hero_idx, skin_table_id: *skin_table_id, is_equip: 0 }));
    }
}

/// Returns the login data and a description of every reference that had to be left out.
/// The save itself is not changed, so nothing the player owns is lost.
pub fn build_sanitized_all_user_data(bundle: AccountBundle) -> (AllUserData, Vec<String>) {
    let now = now_ms();
    let tables = tables();
    let mut fixes = Vec::new();
    let AccountBundle {
        account,
        mut heroes,
        mut skins,
        mut parties,
        items,
        mut weapons,
        shop,
        stages,
        gacha,
        missions,
        story,
        mini_games,
        war,
    } = bundle;

    heroes.retain(|h| {
        let known = tables.hero(h.hero_table_id).is_some();
        if !known {
            fixes.push(format!("hero {} has unknown table id {}", h.hero_idx, h.hero_table_id));
        }
        known
    });
    let owned: HashSet<i64> = heroes.iter().map(|h| h.hero_idx).collect();
    skins.retain(|s| {
        let ok = owned.contains(&s.hero_idx);
        if !ok {
            fixes.push(format!("skin {} belongs to missing hero {}", s.skin_table_id, s.hero_idx));
        }
        ok
    });
    own_free_skins(&mut skins, &heroes, &growth_tables().free_mod_skins());
    check_gear(&mut weapons, &mut heroes, &mut parties, &mut fixes);
    // A decision about something that is gone would open an empty window.
    let has_gear = weapons.iter().any(|w| w.data.inheritance_idx == account.new_option.0);
    let new_option = if has_gear { account.new_option } else { Default::default() };
    let new_demigod =
        if owned.contains(&account.new_demigod_skill.0) { account.new_demigod_skill } else { Default::default() };
    let parties = valid_parties(parties, &heroes, &owned, &mut fixes);
    let active_party_id = match parties.iter().find(|p| p.party_id as u8 == account.active_party_id) {
        Some(_) => account.active_party_id,
        None => {
            fixes.push(format!("active party {} does not exist", account.active_party_id));
            parties[0].party_id as u8
        }
    };

    let user = AllUserData {
        user_base_data: Some(Box::new(UserBaseData {
            back_story_exbattle_id: story.battle,
            back_story_reward_update_time: story.since,
            backstory_boost_count: story.boosts as i8,
            cur_limited_mini_game_table_id: mini_games.coins.event_game,
            limited_mini_game_weekly_item_count: mini_games.coins.event as u16,
            regular_mini_game_weekly_item_count: mini_games.coins.regular as u16,
            back_sory_stage_datas: boxed(story.clears),
            ..user_base(&account, active_party_id, &shop.memberships, &stages, &missions, gacha.dash_count, now)
        })),
        growth_mission_datas: boxed(growth_cells(&missions)),
        hero_datas: boxed(heroes),
        hero_party_datas: boxed(parties),
        item_datas: boxed(items),
        hero_skin_datas: boxed(skins),
        contents_ticket_datas: boxed(stages.tickets),
        daily_stage_event_datas: boxed(stages.daily),
        dungeon_datas: boxed(stages.dungeons),
        boss_choice_datas: boxed(stages.bosses),
        crack_floor_datas: boxed(stages.cracks),
        trait_harvest_datas: boxed(stages.harvests),
        normal_shop_datas: boxed(shop.normal),
        achievement_datas: boxed(missions.counts.achievements.iter().map(|(id, count)| AchievementData {
            achievement_table_id: *id,
            reward_level: missions.achievements.get(id).copied().unwrap_or(0),
            cur_count: *count,
        })),
        beginner_achievement_datas: boxed(missions.counts.beginner.iter().map(|(id, count)| BeginnerAchievementData {
            achievement_table_id: *id,
            reward_level: missions.beginner_steps.get(id).copied().unwrap_or(0),
            cur_count: *count,
        })),
        daily_mission_datas: boxed(missions.counts.daily.iter().map(|(id, count)| DailyMissionData {
            daily_mission_table_id: *id,
            cur_count: *count,
            is_completed: missions.daily.has_mission(*id).into(),
        })),
        weekly_mission_datas: boxed(missions.counts.weekly.iter().map(|(id, count)| WeeklyMissionData {
            weekly_mission_table_id: *id,
            cur_count: *count,
            is_completed: missions.weekly.has_mission(*id).into(),
        })),
        daily_mission_reward_data: Some(Box::new(daily_steps(missions.daily))),
        weekly_mission_reward_data: Some(Box::new(weekly_steps(missions.weekly))),
        daily_spawn_shop_data: Some(Box::new(shop.daily)),
        shop_check_key: 1,
        user_selected_data: Some(Box::new(UserSelectedData {
            beginner_achievement_group_id: missions.beginner.group,
            beginner_achievement_open_time: missions.beginner.opened_at,
            is_ac_beginner_arch: missions.beginner.all_done.into(),
            special_traning_reward_level: missions.training_level,
            is_get_review_reward: missions.review_done.into(),
            tutorial_step_bit: account.tutorial_step_bit,
            inheritance_idx: new_option.0,
            random_option_id: new_option.1,
            random_option_value: new_option.2,
            demi_god_hero_idx: new_demigod.0,
            demi_god_random_dominion_skill_id: new_demigod.1,
            demi_god_random_dominion_skill_level: new_demigod.2,
            god_road_level1: account.god_roads[0],
            god_road_level2: account.god_roads[1],
            god_road_level3: account.god_roads[2],
            god_road_level4: account.god_roads[3],
            god_road_level5: account.god_roads[4],
            cur_war_game_table_id: war.war,
            cur_war_game_difficulty: war.difficulty,
            cur_war_game_region_table_id: war.region,
        })),
        gacha_info_data: Some(Box::new(gacha.points)),
        deep_crack_explore_data: Some(Box::new(stages.deep_crack)),
        attendance_data: Some(Box::new(missions.attendance)),
        war_game_reward_datas: boxed(war.records),
        unlock_lobby_bg_ids: Some(
            [DEFAULT_LOBBY_BG]
                .into_iter()
                .chain(shop.lobbies.into_iter().filter(|id| *id != DEFAULT_LOBBY_BG))
                .collect(),
        ),
        inheritance_datas: boxed(weapons.into_iter().map(|w| w.data)),
        limited_shop_item_datas: boxed(shop.limited),
        shop_in_app_purchase_datas: boxed(shop.packs),
        shop_in_app_select_package_group_datas: boxed(shop.groups),
        growth_mission_line_reward_datas: boxed(missions.growth_lines.iter().map(|&(board, line)| {
            GrowthMissionLineRewardData { growth_mission_table_id: board, growth_mission_line_table_id: line }
        })),
        new_return_attendance_datas: boxed(missions.welcome.map(|w| NewReturnAttendanceData {
            new_return_attendance_type: w.kind,
            new_return_attendance_day: w.day,
            new_return_get_reward_cnt: w.paid,
        })),
        shop_limited_in_app_item_datas: boxed(missions.offers),
        // The client iterates these lists without a null check.
        not_received_purchase_idxs: Some(Vec::new()),
        gacha_waiting_group_infos: boxed(gacha.groups),
        gacha_discount_table_datas: Some(Vec::new()),
        gacha_discount_use_record_datas: Some(Vec::new()),
        focus_gacha_selected_datas: Some(Vec::new()),
        mini_game_shop_datas: boxed(mini_games.shops),
        reroll_gacha_waiting_infos: boxed(gacha.dash),
        weapon_reroll_gacha_waiting_infos: Some(Vec::new()),
        attribution_tower_data: Some(Vec::new()),
        pending_packet_type_list: Some(Vec::new()),
    };
    (user, fixes)
}

/// Expansions that make room for one of every item, those of mods too. The game has no way to buy them.
fn item_expansions() -> u8 {
    let values = &growth_tables().values;
    let missing = (tables().item_count() + 1).saturating_sub(values.item_space);
    missing.div_ceil(values.item_space_step.max(1)).try_into().unwrap_or(u8::MAX)
}

/// Leaves out unknown equipment, and takes off what belongs to a missing hero or shares its slot.
fn check_gear(
    weapons: &mut Vec<OwnedWeapon>,
    heroes: &mut [HeroData],
    parties: &mut [HeroPartyData],
    fixes: &mut Vec<String>,
) {
    weapons.retain(|w| {
        let known = item_tables().is_equipment(w.data.inheritance_table_id);
        if !known {
            fixes.push(format!(
                "weapon {} has unknown table id {}",
                w.data.inheritance_idx, w.data.inheritance_table_id
            ));
        }
        known
    });
    let mut in_party = HashSet::new();
    for idx in parties.iter_mut().flat_map(gear_slots).filter(|idx| **idx != 0) {
        if weapons.iter().any(|w| w.data.inheritance_idx == *idx) {
            in_party.insert(*idx);
        } else {
            *idx = 0;
        }
    }
    let mut worn: Vec<_> = heroes
        .iter_mut()
        .filter_map(|h| Some((h.hero_idx, h.hero_capability_data.as_mut()?.equip_inheritance_datas.as_mut()?)))
        .collect();
    for (_, slots) in &mut worn {
        // Index 0 is an open slot without equipment.
        slots.retain(|e| {
            let idx = e.as_ref().map_or(0, |e| e.inheritance_idx);
            idx == 0 || weapons.iter().any(|w| w.data.inheritance_idx == idx)
        });
    }
    let on_heroes = weapons.iter_mut().filter(|w| !in_party.contains(&w.data.inheritance_idx));
    for weapon in on_heroes.filter(|w| w.hero_idx != 0 || w.data.equip_slot != 0) {
        let (hero_idx, slot, inheritance_idx) = (weapon.hero_idx, weapon.data.equip_slot, weapon.data.inheritance_idx);
        let entry = Some(Box::new(HeroEquipData { equip_slot: slot, inheritance_idx }));
        if !worn.iter().any(|(idx, slots)| *idx == hero_idx && slots.contains(&entry)) {
            fixes.push(format!("weapon {inheritance_idx} is not really worn by hero {hero_idx} in slot {slot}"));
            weapon.data.equip_slot = 0;
        }
    }
}

/// Empties slots whose hero is missing or used twice. There is always at least one party, and the
/// protagonist stands in when the first one has nobody left.
fn valid_parties(
    mut parties: Vec<HeroPartyData>,
    heroes: &[HeroData],
    owned: &HashSet<i64>,
    fixes: &mut Vec<String>,
) -> Vec<HeroPartyData> {
    for party in &mut parties {
        let id = party.party_id;
        let mut used = HashSet::new();
        for (hero, position) in party_slots(party) {
            if *hero != 0 && !(owned.contains(hero) && used.insert(*hero)) {
                fixes.push(format!("party {id} contains missing or repeated hero {hero}"));
                (*hero, *position) = (0, 0);
            }
        }
        // The client reads the hero at this index without a check.
        let members = party_slots(party).iter().filter(|(hero, _)| **hero != 0).count();
        if usize::from(party.protect_target_slot_idx) >= members {
            party.protect_target_slot_idx = 0;
        }
    }
    if parties.is_empty() {
        fixes.push("no party exists".into());
        parties.push(HeroPartyData { party_id: 1, party_name: Some(String::new()), ..Default::default() });
    }
    let first = &mut parties[0];
    if party_slots(first).iter().all(|(hero, _)| **hero == 0) {
        if let Some(protagonist) = heroes.iter().find(|h| h.hero_table_id == PROTAGONIST) {
            (first.hero_slot1, first.position_slot1) = (protagonist.hero_idx, 1);
        }
    }
    parties
}

fn growth_cells(missions: &MissionState) -> impl Iterator<Item = GrowthMissionData> + '_ {
    missions.counts.growth.iter().map(|(&(board, cell), count)| GrowthMissionData {
        growth_mission_table_id: board,
        growth_mission_list_table_id: cell,
        cur_count: *count,
        is_completed: missions.growth_cells.contains(&(board, cell)).into(),
    })
}

fn daily_steps(state: PointState) -> DailyMissionRewardData {
    let step = |i| state.has_step(i).into();
    DailyMissionRewardData {
        reward_point: state.points.min(u8::MAX.into()) as u8,
        is_reward_step1: step(0),
        is_reward_step2: step(1),
        is_reward_step3: step(2),
        is_reward_step4: step(3),
        is_reward_step5: step(4),
        is_reward_step6: step(5),
    }
}

fn weekly_steps(state: PointState) -> WeeklyMissionRewardData {
    let step = |i| state.has_step(i).into();
    WeeklyMissionRewardData {
        reward_point: state.points.min(u8::MAX.into()) as u8,
        is_reward_step1: step(0),
        is_reward_step2: step(1),
        is_reward_step3: step(2),
        is_reward_step4: step(3),
        is_reward_step5: step(4),
        is_reward_step6: step(5),
    }
}

/// The client adds a day to `daily_reset_time` itself, so it is the start of today.
/// Times are Unix milliseconds, except `reg_time`, which the client reads as seconds.
/// A "latest update" of 0 would be taken for the year 1970 and produce absurd catch-up rewards.
fn user_base(
    acc: &AccountRecord,
    active_party_id: u8,
    memberships: &[ShopMonthlyPayData],
    stages: &StageState,
    missions: &MissionState,
    dash_count: i8,
    now: i64,
) -> UserBaseData {
    let deep = stages.deep_crack.deep_crack_use_crack_floor_id;
    let deep = stages.cracks.iter().find(|c| c.crack_region_table_id == deep).cloned().unwrap_or_default();
    let pay =
        |id| memberships.iter().find(|m| m.monthly_pay_id == id).map_or((0, 0), |m| (m.expire_time, m.reward_time));
    UserBaseData {
        monthly_pay_expire_time1: pay(1).0,
        monthly_pay_reward_time1: pay(1).1,
        monthly_pay_expire_time2: pay(2).0,
        monthly_pay_reward_time2: pay(2).1,
        monthly_pay_expire_time3: pay(3).0,
        monthly_pay_reward_time3: pay(3).1,
        monthly_pay_expire_time4: pay(4).0,
        monthly_pay_reward_time4: pay(4).1,
        monthly_pay_expire_time5: pay(5).0,
        monthly_pay_reward_time5: pay(5).1,
        uid: acc.uid,
        gold: acc.gold,
        cash: acc.cash,
        cash_free: acc.cash_free,
        faith_lv: acc.faith_lv,
        faith_exp: acc.faith_exp,
        name: Some(acc.nickname.clone()),
        ser_name: Some(acc.ser_name.clone()),
        user_tag: Some(acc.user_tag.clone()),
        active_party_id,
        tutorial_step: acc.tutorial_step,
        playing_stage_type: stages.playing.0,
        playing_stage_key: stages.playing.1,
        deep_crack_reward_number: deep.reward_number,
        deep_crack_limit_reward_number: deep.limit_reward_number,
        boss_choice_ticket_buy_count: stages.boss_tickets_bought,
        reg_time: acc.created_at_ms / 1000,
        daily_reset_time: day_start_ms(day_number(now)),
        stage_latest_update_time: now,
        back_story_stage_latest_update_time: now,
        tribute_latest_update_time: missions.tribute.collected_at,
        tribute_boost_count: missions.tribute.boosts as i8,
        oil_use_hero_table_id: acc.oil.0,
        oil_latest_update_time: if acc.oil.0 > 0 { acc.oil.1 } else { now },
        item_inven_expand_count: item_expansions(),
        inheritance_inven_expand_count: acc.gear_expand,
        hero_inven_expand_count: acc.hero_expand,
        trait_point: acc.trait_point,
        app_chatting_latest_update_time: now,
        app_board_latest_update_time: now,
        new_return_attendance_start_time: missions.welcome.map_or(0, |w| w.started_at),
        special_traning_total_score: missions.training_score,
        special_traning_latest_update_time: now,
        mini_game_latest_update_time: now,
        trait_latest_update_time: now,
        gacha_latest_update_time: now,
        free_reroll_gacha_count: dash_count,
        hero_accessory_latest_update_time: now,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_tables::complete_hero;

    fn hero(hero_idx: i64, hero_table_id: i32) -> HeroData {
        let mut h = HeroData { hero_idx, hero_table_id, lv: 1, ..Default::default() };
        complete_hero(&mut h);
        h
    }

    fn bundle(heroes: Vec<HeroData>, parties: Vec<HeroPartyData>) -> AccountBundle {
        let account = AccountRecord { uid: 1, active_party_id: 7, faith_lv: 1, ..Default::default() };
        AccountBundle { account, heroes, parties, ..Default::default() }
    }

    #[test]
    fn free_costumes_of_mods_belong_to_everybody_who_has_the_hero() {
        let mut skins = vec![HeroSkinData { hero_idx: 5, skin_table_id: 60_001, is_equip: 1 }];
        own_free_skins(&mut skins, &[hero(5, 1), hero(6, 2)], &[(60_001, 1), (60_002, 1), (60_003, 3)]);
        let all: Vec<_> = skins.iter().map(|s| (s.hero_idx, s.skin_table_id, s.is_equip)).collect();
        assert_eq!(all, [(5, 60_001, 1), (5, 60_002, 0)]);
    }

    #[test]
    fn e20_dangling_references_never_reach_the_client() {
        let party = HeroPartyData {
            party_id: 1,
            hero_slot1: 99,
            position_slot1: 1,
            hero_slot2: 5,
            position_slot2: 2,
            hero_slot3: 5,
            position_slot3: 3,
            hero_slot4: 6,
            position_slot4: 4,
            ..Default::default()
        };
        let mut b = bundle(vec![hero(5, 1), hero(6, 9101)], vec![party]);
        b.skins = vec![HeroSkinData { hero_idx: 99, skin_table_id: 1, is_equip: 1 }];
        let (user, fixes) = build_sanitized_all_user_data(b);

        assert_eq!(user.hero_datas.unwrap().len(), 1);
        assert!(user.hero_skin_datas.unwrap().is_empty());
        let p = user.hero_party_datas.unwrap()[0].clone().unwrap();
        assert_eq!((p.hero_slot1, p.position_slot1), (0, 0));
        assert_eq!((p.hero_slot2, p.position_slot2), (5, 2));
        assert_eq!((p.hero_slot3, p.position_slot3, p.hero_slot4), (0, 0, 0));
        assert_eq!(user.user_base_data.unwrap().active_party_id, 1);
        assert_eq!(fixes.len(), 6, "{fixes:?}");
    }

    #[test]
    fn an_account_without_a_usable_party_gets_the_protagonist() {
        for parties in [vec![], vec![HeroPartyData { party_id: 2, ..Default::default() }]] {
            let (user, _) = build_sanitized_all_user_data(bundle(vec![hero(5, 1)], parties));
            let p = user.hero_party_datas.unwrap()[0].clone().unwrap();
            assert_eq!((p.hero_slot1, p.position_slot1), (5, 1));
        }
    }

    /// The client starts no battle and no story while the bag is full.
    #[test]
    fn one_of_every_item_never_fills_the_bag() {
        let (user, _) = build_sanitized_all_user_data(bundle(vec![hero(5, 1)], vec![]));
        let bought = usize::from(user.user_base_data.unwrap().item_inven_expand_count);
        let values = &growth_tables().values;
        assert!(values.item_space + values.item_space_step * bought > tables().item_count());
    }

    #[test]
    fn no_list_or_object_of_the_login_data_is_null() {
        let (user, _) = build_sanitized_all_user_data(bundle(vec![hero(5, 1)], vec![]));
        let wire = rmp_serde::to_vec(&user).unwrap();
        let decoded: Vec<serde_json::Value> = rmp_serde::from_slice(&wire).unwrap();
        assert_eq!(decoded.len(), 44);
        let nulls: Vec<_> = decoded.iter().enumerate().filter(|(_, v)| v.is_null()).map(|(i, _)| i).collect();
        assert!(nulls.is_empty(), "null at keys {nulls:?}");
    }
}
