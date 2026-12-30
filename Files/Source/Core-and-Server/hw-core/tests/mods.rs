//! What belongs to a mod leaves the save when the mod is turned off, and comes back as it was. This changes the tables
//! for the whole program, so it is a program of its own.

use hw_core::storage::backup::read_info;
use hw_core::storage::mod_ops::ModThings;
use hw_core::storage::NormalizedStore;
use hw_core::table::set_additions;
use rusqlite::Connection;
use serde_json::json;

const ACC: &str = "tester";

fn all(conn: &Connection, sql: &str) -> Vec<String> {
    let mut sql = conn.prepare(sql).unwrap();
    let count = sql.column_count();
    let row = |r: &rusqlite::Row| {
        Ok((0..count).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join(","))
    };
    sql.query_map([], row).unwrap().map(Result::unwrap).collect()
}

#[test]
fn things_of_a_mod_wait_until_it_is_on_again() {
    let dir = std::env::temp_dir().join(format!("hw_mods_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let s = NormalizedStore::open(dir.join("t.db")).unwrap();
    let uid = s.get_or_create_account(ACC, "Commander").unwrap().uid;
    let has_mods = || read_info(&dir.join("t.db"), ACC).unwrap().unwrap().has_mods;
    let things = || ModThings::read(&dir.join("t.db"), ACC).unwrap();
    assert!(!has_mods() && things().is_empty(), "a new save has nothing of mods");
    let conn = s.connect().unwrap();
    let growth: serde_json::Value = serde_json::from_str(include_str!("../data/growth_tables.json")).unwrap();
    let catalog: serde_json::Value = serde_json::from_str(include_str!("../data/catalog.json")).unwrap();
    let mut item = catalog["items"][0].clone();
    item[0] = json!(900001);
    let turn_on = || {
        let additions = json!({
            "growth": {
                "gear": {"900014": growth["gear"]["201501"]},
                "skins": {"60008": [9001, 0, false, 0], "60009": [1, 0, false, 0]},
                "heroes": {"9001": growth["heroes"]["17"]},
                "dominions": {"11000": [[990012, 0]]},
            },
            "catalog": {"items": [item]},
        });
        set_additions(serde_json::from_value(additions).unwrap());
    };

    conn.execute_batch(&format!(
        "INSERT INTO heroes (hero_idx, uid, hero_table_id, lv) VALUES (50, {uid}, 9001, 33), (51, {uid}, 17, 20);
         INSERT INTO heroes (hero_idx, uid, hero_table_id, lv, demigod_group, demigod_skill, demigod_skill_lv)
             VALUES (52, {uid}, 7, 60, 1, 990012, 4), (53, {uid}, 11, 60, 1, 990012, 5);
         INSERT INTO hero_skills VALUES (50, 10469, 3);
         INSERT INTO hero_skins VALUES ({uid}, 50, 60008, 1), ({uid}, 51, 60009, 1), ({uid}, 51, 9, 0);
         INSERT INTO inheritances (inheritance_idx, uid, table_id, equip_hero_idx, equip_slot, lv)
             VALUES (70, {uid}, 900014, 51, 1, 44), (71, {uid}, 201501, 50, 1, 5), (72, {uid}, 900014, 0, 0, 1);
         INSERT INTO items (item_idx, uid, item_table_id, count) VALUES (80, {uid}, 900001, 7), (81, {uid}, 66, 9);
         INSERT INTO mails (mail_idx, uid, title, body, rewards_json, sent_at_ms, expire_at_ms) VALUES
             (90, {uid}, 'a', '', '[{{\"weapon\":{{\"id\":900014,\"count\":1}}}}]', 1, 2),
             (91, {uid}, 'b', '', '[{{\"gold\":5}}]', 1, 2);
         UPDATE accounts SET lobby_hero_idx = 50, new_demigod_hero = 52, new_demigod_skill = 990012;"
    ))
    .unwrap();
    let tables = ["heroes", "hero_skills", "hero_skins", "inheritances", "items", "mails"];
    let look = || tables.map(|t| all(&conn, &format!("SELECT * FROM {t} ORDER BY 1, 2, 3"))).concat();
    let everything = look();

    let of_mods = ModThings {
        heroes: [9001].into(),
        costumes: [60008, 60009].into(),
        gear: [900014].into(),
        items: [900001].into(),
        skills: [990012].into(),
    };

    turn_on();
    assert_eq!(s.settle_mods(ACC).unwrap(), (0, 0));
    assert_eq!(look(), everything);
    assert_eq!((has_mods(), things()), (true, of_mods));
    let mut of_mods = things();
    let one = of_mods.take(&ModThings { gear: [900014, 5].into(), costumes: [60009].into(), ..Default::default() });
    assert_eq!(
        (one.counts(), of_mods.counts().join(" ")),
        (vec!["服装 1".into(), "装备 1".into()], "角色 1 服装 1 道具 1 技能 1".into())
    );
    let of_mods = things();

    set_additions(Default::default());
    assert_eq!(s.settle_mods(ACC).unwrap().0, 8, "a hero, two weapons, an item, a costume, a mail and two skills");
    assert_eq!(s.settle_mods(ACC).unwrap(), (0, 0));
    assert_eq!((has_mods(), things()), (true, of_mods), "what waits belongs to the save too");
    let numbers = |sql: &str| all(&conn, sql).concat();
    assert_eq!(numbers("SELECT inheritance_idx, equip_hero_idx FROM inheritances"), "Integer(71),Integer(0)");
    assert_eq!(numbers("SELECT item_idx FROM items"), "Integer(81)");
    assert_eq!(numbers("SELECT mail_idx FROM mails"), "Integer(91)");
    assert_eq!(numbers("SELECT demigod_skill FROM heroes WHERE demigod_group = 1"), "Integer(10961)Integer(10961)");
    assert_eq!(numbers("SELECT new_demigod_skill FROM accounts"), "Integer(10961)");
    assert_eq!(numbers("SELECT skin_table_id FROM hero_skins"), "Integer(9)");
    assert_eq!(
        numbers("SELECT h.hero_table_id FROM accounts JOIN heroes h ON hero_idx = lobby_hero_idx"),
        "Integer(1)"
    );
    assert!(s.load_account_bundle(ACC).is_ok());

    // Meanwhile the hero got another weapon and costume. They stay, and what comes back goes to the bag.
    conn.execute_batch(
        "UPDATE inheritances SET equip_hero_idx = 51, equip_slot = 1; UPDATE hero_skins SET is_equip = 1;
         UPDATE heroes SET demigod_skill = 10965 WHERE hero_idx = 53",
    )
    .unwrap();
    turn_on();
    assert_eq!(s.settle_mods(ACC).unwrap().0, 0);
    assert_eq!(numbers("SELECT inheritance_idx FROM inheritances WHERE equip_hero_idx = 51"), "Integer(71)");
    assert_eq!(numbers("SELECT skin_table_id FROM hero_skins WHERE hero_idx = 51 AND is_equip = 1"), "Integer(9)");
    assert_eq!(numbers("SELECT demigod_skill FROM heroes WHERE demigod_group = 1"), "Integer(990012)Integer(10965)");
    conn.execute_batch(
        "UPDATE heroes SET demigod_skill = 990012 WHERE hero_idx = 53;
         UPDATE inheritances SET equip_hero_idx = 50 WHERE inheritance_idx = 71;
         UPDATE inheritances SET equip_hero_idx = 51, equip_slot = 1 WHERE inheritance_idx = 70;
         UPDATE hero_skins SET is_equip = skin_table_id > 100",
    )
    .unwrap();
    assert_eq!(look(), everything, "nothing else was lost");
    assert_eq!(numbers("SELECT count(*) FROM put_away"), "Integer(0)");

    // A hero who was let go does not get a costume back.
    set_additions(Default::default());
    s.settle_mods(ACC).unwrap();
    conn.execute_batch("DELETE FROM heroes WHERE hero_idx = 51").unwrap();
    turn_on();
    s.settle_mods(ACC).unwrap();
    assert_eq!(numbers("SELECT skin_table_id FROM hero_skins"), "Integer(60008)");
    assert_eq!(numbers("SELECT equip_hero_idx FROM inheritances WHERE inheritance_idx = 70"), "Integer(0)");
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}
