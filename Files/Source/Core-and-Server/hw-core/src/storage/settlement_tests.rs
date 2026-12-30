//! Exit a child test process during a real write, without running transaction destructors.
use std::{cell::Cell, env, fs, process};

use rusqlite::{hooks::Action, types::Value, Connection};

use super::{gacha_ops::Payment, ledger::Good, test_support::*, NormalizedStore};

const STOPPED: i32 = 86;
const GOLD: Payment = Payment { kind: 1, ticket_idx: 0 };
const CRYSTALS: Payment = Payment { kind: 2, ticket_idx: 0 };

thread_local! {
    static STOP_AT: Cell<Option<(Action, &'static str)>> = const { Cell::new(None) };
}

pub(super) fn watch(conn: &mut Connection) -> rusqlite::Result<()> {
    if let Some((action, table)) = STOP_AT.get() {
        conn.update_hook(Some(move |op: Action, _: &str, name: &str, _: i64| {
            if op == action && name == table {
                process::exit(STOPPED);
            }
        }))?;
    }
    Ok(())
}

fn snapshot(s: &NormalizedStore) -> Vec<(String, Vec<Vec<Value>>)> {
    let conn = s.connect().unwrap();
    let status: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
    assert_eq!(status, "ok");
    let mut tables = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").unwrap();
    let mut saved = Vec::new();
    for name in tables.query_map([], |row| row.get::<_, String>(0)).unwrap() {
        let name = name.unwrap();
        let mut query = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let columns = query.column_count();
        let rows = query
            .query_map([], |r| (0..columns).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Value>>>())
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        saved.push((name, rows));
    }
    saved
}

fn settle(s: &NormalizedStore, case: &str, id: i64) {
    match case {
        "shop" => {
            s.buy_normal(ACC, 5, 0, 1).unwrap();
        }
        "pack" => {
            s.finish_pack_order(ACC, id).unwrap();
        }
        "search" => {
            s.search_gacha(ACC, 1, GOLD, 0, 1).unwrap();
        }
        "hire" => {
            s.contract_gacha(ACC, id, CRYSTALS).unwrap();
        }
        "mail" => {
            s.claim_mails(ACC, &[id, id]).unwrap();
        }
        "stage" => {
            s.end_stage(ACC, id, &[1, 27]).unwrap();
        }
        _ => panic!("unknown settlement"),
    }
}

#[test]
fn skipped_guard_insert_is_not_a_duplicate() {
    let (_dir, s) = store();
    s.current_wealth(ACC).unwrap();
    set(&s, "CREATE TRIGGER skip BEFORE INSERT ON heroes BEGIN SELECT RAISE(IGNORE); END");
    let before = snapshot(&s);
    let claim = || s.change(ACC, |tx, uid| super::ledger::grant(tx, uid, &[Good::Hero { id: 2, count: 1 }]));
    assert!(claim().is_err());
    assert_eq!(snapshot(&s), before);
    set(&s, "DROP TRIGGER skip");
    assert_eq!(claim().unwrap().heroes.len(), 1);
    assert!(claim().unwrap().heroes.is_empty());
}

#[test]
fn skipped_order_removal_cannot_leave_two_open_orders() {
    let (_dir, s) = store();
    let id = s.open_pack_order(ACC, 4).unwrap();
    set(&s, "CREATE TRIGGER skip BEFORE DELETE ON pack_orders BEGIN SELECT RAISE(IGNORE); END");
    let before = snapshot(&s);
    assert!(s.open_pack_order(ACC, 5).is_err());
    assert_eq!(snapshot(&s), before);
    set(&s, "DROP TRIGGER skip");
    assert_eq!(s.finish_pack_order(ACC, id).unwrap().pack_id, 4);
}

#[test]
fn settlement_unnumbered_receipt_cannot_consume_two_orders() {
    let (_dir, s) = store();
    s.open_pack_order(ACC, 4).unwrap();
    set(&s, "INSERT INTO pack_orders (uid, pack_id) SELECT uid, 5 FROM accounts");
    let before = snapshot(&s);
    assert!(s.finish_pack_order(ACC, 0).is_err());
    assert_eq!(snapshot(&s), before);
}

#[test]
fn skipped_waiting_removal_cannot_mix_two_searches() {
    let (_dir, s) = store();
    s.gm_set_currency(ACC, 1_000_000, 0, 10_000).unwrap();
    let search = || s.search_gacha(ACC, 1, GOLD, 0, 1);
    search().unwrap();
    set(&s, "CREATE TRIGGER skip BEFORE DELETE ON gacha_waiting BEGIN SELECT RAISE(IGNORE); END");
    let before = snapshot(&s);
    assert!(search().is_err());
    assert_eq!(snapshot(&s), before);
    set(&s, "DROP TRIGGER skip");
    assert_eq!(search().unwrap().found.len(), 5);
}

#[test]
fn interruption_before_commit() {
    use Action::{SQLITE_DELETE, SQLITE_INSERT, SQLITE_UPDATE};
    let cases = [
        ("shop", SQLITE_UPDATE, "accounts"),
        ("pack", SQLITE_DELETE, "pack_orders"),
        ("search", SQLITE_INSERT, "gacha_waiting"),
        ("hire", SQLITE_UPDATE, "gacha_waiting"),
        ("mail", SQLITE_UPDATE, "mails"),
        ("stage", SQLITE_INSERT, "stage_clears"),
    ];
    if let Ok(child) = env::var("HW_T06_CHILD") {
        let dir = env::current_dir().unwrap();
        assert!(dir.starts_with(env::temp_dir()) && dir.join("t06.fixture").is_file());
        let (case, action, table) = cases.into_iter().find(|c| c.0 == child).unwrap();
        let id = fs::read_to_string(dir.join("t06.fixture")).unwrap().parse().unwrap();
        let s = NormalizedStore::open(dir.join("t.db")).unwrap();
        STOP_AT.set(Some((action, table)));
        settle(&s, case, id);
        panic!("did not interrupt {case}");
    }
    for (case, _, _) in cases {
        let (_dir, s) = store();
        let dir = s.db_path().parent().unwrap();
        s.gm_set_currency(ACC, 1_000_000, 0, 10_000).unwrap();
        let id = match case {
            "pack" => s.open_pack_order(ACC, 10).unwrap(),
            "hire" => s.search_gacha(ACC, 1, GOLD, 0, 1).unwrap().found[0].waiting_idx,
            "mail" => s.send_mail(ACC, "test", "", &[Good::Gold(1000)], 1).unwrap(),
            "stage" => {
                set(&s, "INSERT INTO stage_clears SELECT uid,59,1,1 FROM accounts");
                s.start_stage(ACC, 1, &[protagonist(&s)]).unwrap()
            }
            _ => 0,
        };
        fs::write(dir.join("t06.fixture"), id.to_string()).unwrap();
        let before = snapshot(&s);
        let child = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::settlement_tests::interruption_before_commit",
                "--test-threads=1",
                "--nocapture",
            ])
            .current_dir(dir)
            .env("HW_T06_CHILD", case)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(STOPPED), "{case}: {child:?}");
        let reopened = NormalizedStore::open(s.db_path()).unwrap();
        assert_eq!(snapshot(&reopened), before, "{case} changed before commit");
        settle(&reopened, case, id);
        assert_ne!(snapshot(&reopened), before, "{case} did not settle");
        println!("{case} recovered and retried");
    }
}
