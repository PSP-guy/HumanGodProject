//! Mailbox.
//! The client remembers read mails on this PC by their number, for every save it ever opened.
//! A number must therefore never be used twice, not even after a new game or a restored backup.

use std::collections::BTreeSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::MailData;
use crate::game_error::GameError;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{now_ms, NormalizedStore};

/// The client's mailbox holds 100 mails.
const MAILBOX_SIZE: usize = 100;
const DAY_MS: i64 = 86_400_000;
const MAX_DAYS: u32 = 3650;
/// A mail can expire while the open mailbox still shows it. The client has no text for a refusal, so it still pays.
const LATE_CLAIM_MS: i64 = DAY_MS;

/// `EMailRewardType` of the client.
const REWARD_ITEM: u8 = 2;
const REWARD_GEAR: u8 = 3;

const OPEN: &str = "claimed_at_ms IS NULL AND expire_at_ms > ?2";

pub struct ClaimedMails {
    pub changes: Changes,
    /// Mails the client must remove from its list.
    pub done: Vec<i64>,
}

fn next_mail_idx(conn: &Connection) -> rusqlite::Result<i64> {
    let last: i64 = conn.query_row("SELECT COALESCE(MAX(mail_idx), 0) FROM mails", [], |r| r.get(0))?;
    Ok(now_ms().max(last + 1))
}

/// Gives open mails new numbers. After a restore the client may already know the old ones as read.
pub(super) fn renumber_open_mails(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let open: Vec<i64> = tx
        .prepare("SELECT mail_idx FROM mails WHERE claimed_at_ms IS NULL ORDER BY mail_idx")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for idx in open {
        tx.execute("UPDATE mails SET mail_idx = ?1 WHERE mail_idx = ?2", params![next_mail_idx(&tx)?, idx])?;
    }
    tx.commit()?;
    Ok(())
}

fn to_client(idx: i64, title: String, body: String, goods: &[Good], sent_ms: i64, expire_ms: i64) -> MailData {
    let seconds = |ms: i64| (ms / 1000).clamp(0, i32::MAX.into()) as i32;
    let mut mail = MailData {
        mail_idx: idx,
        reg_date: seconds(sent_ms),
        expire_date: seconds(expire_ms),
        title_text_en: Some(title.clone()),
        title_text_jp: Some(title.clone()),
        title_text_cn_sim: Some(title.clone()),
        title_text_cn_tra: Some(title.clone()),
        title_text: Some(title),
        msg_text_en: Some(body.clone()),
        msg_text_jp: Some(body.clone()),
        msg_text_cn_sim: Some(body.clone()),
        msg_text_cn_tra: Some(body.clone()),
        msg_text: Some(body),
        ..Default::default()
    };
    let mut attached = Vec::new();
    for good in goods {
        match *good {
            Good::Gold(n) => mail.gold = mail.gold.saturating_add(n),
            Good::Cash(n) => mail.cash = mail.cash.saturating_add(n),
            Good::CashFree(n) => mail.cash_free = mail.cash_free.saturating_add(n),
            Good::Item { id, count } => attached.push(format!("{REWARD_ITEM},{id},{count}")),
            // The mailbox has no place for the level and the options.
            Good::Weapon { id, count }
            | Good::RaisedWeapon { id, count, .. }
            | Good::ChosenStigma { id, count, .. } => attached.push(format!("{REWARD_GEAR},{id},{count}")),
            // `send_mail` refuses these.
            Good::Hero { .. } | Good::Accessory { .. } | Good::Lobby(_) => {}
        }
    }
    if !attached.is_empty() {
        mail.reward_info = Some(format!("{},{}", attached.len(), attached.join(",")));
    }
    mail
}

pub(super) fn put_mail(tx: &Transaction, uid: i64, title: &str, body: &str, goods: &[Good], days: u32) -> Result<i64> {
    ledger::validate(goods)?;
    // How the mailbox shows any other kind is not known.
    let shown = |g: &Good| !matches!(g, Good::Hero { .. } | Good::Accessory { .. } | Good::Lobby(_));
    if !goods.iter().all(shown) {
        return Err(GameError::InvalidValues.into());
    }
    let (idx, now) = (next_mail_idx(tx)?, now_ms());
    let expires = now + i64::from(days.clamp(1, MAX_DAYS)) * DAY_MS;
    super::write_one(
        tx,
        "INSERT INTO mails (mail_idx, uid, title, body, rewards_json, sent_at_ms, expire_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![idx, uid, title, body, serde_json::to_string(goods)?, now, expires],
    )?;
    Ok(idx)
}

impl NormalizedStore {
    pub fn send_mail(&self, account_id: &str, title: &str, body: &str, goods: &[Good], days: u32) -> Result<i64> {
        self.change(account_id, |tx, uid| put_mail(tx, uid, title, body, goods, days))
    }

    /// Whether the save has room for these goods right now. Changes nothing.
    pub fn check_room(&self, account_id: &str, goods: &[Good]) -> Result<()> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let mut conn = self.connect()?;
        ledger::grant(&conn.transaction()?, uid, goods)?;
        Ok(())
    }

    pub fn mail_count(&self, account_id: &str) -> Result<i32> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let sql = format!("SELECT COUNT(*) FROM mails WHERE uid = ?1 AND {OPEN}");
        Ok(self.connect()?.query_row(&sql, params![uid, now_ms()], |r| r.get(0))?)
    }

    /// Open mails, newest first. The rest shows up once there is room again.
    pub fn list_mails(&self, account_id: &str) -> Result<Vec<MailData>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let conn = self.connect()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT mail_idx, title, body, rewards_json, sent_at_ms, expire_at_ms FROM mails
             WHERE uid = ?1 AND {OPEN} ORDER BY mail_idx DESC LIMIT {MAILBOX_SIZE}"
        ))?;
        let mails = stmt
            .query_map(params![uid, now_ms()], |r| {
                // An unreadable reward is refused when claimed; it must not empty the whole mailbox.
                let goods: Vec<Good> = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
                Ok(to_client(r.get(0)?, r.get(1)?, r.get(2)?, &goods, r.get(4)?, r.get(5)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(mails)
    }

    /// Pays out open mails. Mails claimed before are reported as done but pay nothing, so a repeated
    /// request is harmless. Expired ones are left out, and so are ones that cannot be paid, unless
    /// there is nothing else.
    pub fn claim_mails(&self, account_id: &str, mail_idxs: &[i64]) -> Result<ClaimedMails> {
        let wanted: BTreeSet<i64> = mail_idxs.iter().copied().collect();
        if wanted.len() > MAILBOX_SIZE {
            return Err(GameError::TooManyMails.into());
        }
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let refusal = match self.pay_mails(uid, &wanted, true) {
            Err(e) if wanted.len() > 1 => e,
            result => return result,
        };
        // A mail that does not exist means the request is wrong; a failing database is no refusal at all.
        if matches!(refusal.downcast_ref(), None | Some(GameError::UnknownMail)) {
            return Err(refusal);
        }
        let mut payable = BTreeSet::new();
        for idx in wanted {
            payable.insert(idx);
            if let Err(e) = self.pay_mails(uid, &payable, false) {
                if !e.is::<GameError>() {
                    return Err(e);
                }
                payable.remove(&idx);
            }
        }
        if payable.is_empty() {
            return Err(refusal);
        }
        self.pay_mails(uid, &payable, true)
    }

    /// All of these mails or none. Without `keep` it only finds out whether they can be paid.
    fn pay_mails(&self, uid: i64, wanted: &BTreeSet<i64>, keep: bool) -> Result<ClaimedMails> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let mut goods = Vec::new();
        let mut done = Vec::new();
        for &idx in wanted {
            let (rewards, claimed, expire): (String, bool, i64) = tx
                .query_row(
                    "SELECT rewards_json, claimed_at_ms IS NOT NULL, expire_at_ms FROM mails
                     WHERE uid = ?1 AND mail_idx = ?2",
                    params![uid, idx],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?
                .ok_or(GameError::UnknownMail)?;
            if !claimed {
                if expire + LATE_CLAIM_MS <= now {
                    continue;
                }
                goods.extend(serde_json::from_str::<Vec<Good>>(&rewards).map_err(|_| GameError::BrokenMail)?);
                super::write_one(
                    &tx,
                    "UPDATE mails SET claimed_at_ms = ?1 WHERE mail_idx = ?2 AND uid = ?3 AND claimed_at_ms IS NULL",
                    params![now, idx, uid],
                )?;
            }
            done.push(idx);
        }
        if done.is_empty() {
            return Err(GameError::UnknownMail.into());
        }
        let changes = ledger::grant(&tx, uid, &goods)?;
        if keep {
            tx.commit()?;
        }
        Ok(ClaimedMails { changes, done })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::backup::BackupKind;

    const ACC: &str = "mail_test";

    fn store(name: &str) -> (std::path::PathBuf, NormalizedStore) {
        let dir = std::env::temp_dir().join(format!("hw_mail_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = NormalizedStore::open(dir.join("t.db")).unwrap();
        (dir, s)
    }

    fn refused<T>(r: Result<T>) -> GameError {
        *r.err().expect("must be refused").downcast_ref::<GameError>().expect("must be a game error")
    }

    #[test]
    fn settlement_mail_probe_must_propagate_database_errors() {
        let (dir, s) = store("probe");
        let send = || s.send_mail(ACC, "x", "", &[Good::Gold(5)], 1).unwrap();
        let (broken, blocked, valid) = (send(), send(), send());
        s.connect()
            .unwrap()
            .execute_batch(&format!(
                "UPDATE mails SET rewards_json = '?' WHERE mail_idx = {broken};
             CREATE TRIGGER stop_claim AFTER UPDATE OF claimed_at_ms ON mails
             WHEN NEW.mail_idx = {blocked} BEGIN SELECT RAISE(ABORT, 'probe failed'); END;"
            ))
            .unwrap();
        let result = s.claim_mails(ACC, &[broken, blocked, valid]);
        assert!(result.is_err_and(|e| e.is::<rusqlite::Error>()));
        assert_eq!(s.mail_count(ACC).unwrap(), 3);
        assert_eq!(s.current_wealth(ACC).unwrap().gold, 15_000);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mail_pays_exactly_once() {
        let (dir, s) = store("once");
        let goods =
            [Good::Gold(1000), Good::CashFree(50), Good::Item { id: 13, count: 2 }, Good::Item { id: 14, count: 1 }];
        let idx = s.send_mail(ACC, "标题", "正文", &goods, 30).unwrap();
        let list = s.list_mails(ACC).unwrap();
        assert_eq!((s.mail_count(ACC).unwrap(), list.len()), (1, 1));
        assert_eq!((list[0].gold, list[0].cash_free), (1000, 50));
        assert_eq!(list[0].reward_info.as_deref(), Some("2,2,13,2,2,14,1"));

        // The same mail twice in one request, then the same request again.
        let first = s.claim_mails(ACC, &[idx, idx]).unwrap();
        assert_eq!((first.changes.wealth.gold, first.changes.wealth.changed_gold), (16_000, 1000));
        assert_eq!((first.changes.wealth.cash_free, first.changes.items.len()), (3050, 2));
        let again = s.claim_mails(ACC, &[idx]).unwrap();
        assert_eq!((again.changes.wealth.gold, again.changes.wealth.changed_gold), (16_000, 0));
        assert_eq!((again.done, again.changes.items.len()), (vec![idx], 0));
        assert_eq!((s.mail_count(ACC).unwrap(), s.list_mails(ACC).unwrap().len()), (0, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn weapons_and_stigmata_come_by_mail() {
        let (dir, s) = store("gear");
        let goods = [Good::RaisedWeapon { id: 209502, count: 1, skill_lv: 5 }, Good::Weapon { id: 160071, count: 2 }];
        s.check_room(ACC, &goods).unwrap();
        assert!(s.load_account_bundle(ACC).unwrap().weapons.is_empty(), "only a question");
        assert!(s.check_room(ACC, &[Good::Gold(i64::MAX)]).is_err());
        let idx = s.send_mail(ACC, "x", "", &goods, 1).unwrap();
        assert_eq!(s.list_mails(ACC).unwrap()[0].reward_info.as_deref(), Some("2,3,209502,1,3,160071,2"));
        let got = s.claim_mails(ACC, &[idx]).unwrap().changes.weapons;
        assert_eq!(got.len(), 3);
        assert!(got.iter().all(|g| g.skill_lv == if g.inheritance_table_id == 209502 { 5 } else { 1 }));
        for (id, skill_lv) in [(209502, 0), (209502, 6), (160071, 2)] {
            assert!(s.send_mail(ACC, "x", "", &[Good::RaisedWeapon { id, count: 1, skill_lv }], 1).is_err());
        }
        assert!(got.iter().filter(|g| g.inheritance_table_id == 160071).all(|g| g.random_option_id1 > 0));
        let saved = s.load_account_bundle(ACC).unwrap().weapons;
        assert_eq!((saved.len(), saved.iter().map(|g| g.data.skill_lv).max()), (3, Some(5)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chosen_options_arrive_as_they_were_sent() {
        let (dir, s) = store("options");
        let same = [(52, 10); 3];
        let good = |id, options| [Good::ChosenStigma { id, count: 2, options }];
        let idx = s.send_mail(ACC, "x", "", &good(160071, same), 1).unwrap();
        assert_eq!(s.list_mails(ACC).unwrap()[0].reward_info.as_deref(), Some("1,3,160071,2"));
        s.claim_mails(ACC, &[idx]).unwrap();
        let saved = s.load_account_bundle(ACC).unwrap().weapons;
        assert_eq!(saved.len(), 2);
        for d in saved.iter().map(|w| &w.data) {
            let options = [
                (d.random_option_id1, d.random_option_value1),
                (d.random_option_id2, d.random_option_value2),
                (d.random_option_id3, d.random_option_value3),
            ];
            assert_eq!(options, same);
        }
        // Too high, one missing, one too many, an unknown stat, and gear without options.
        for (id, options) in [
            (160071, [(52, 11), (52, 10), (52, 10)]),
            (160071, [(52, 10), (52, 10), (0, 0)]),
            (120011, [(52, 10), (52, 10), (0, 0)]),
            (160071, [(52, 10), (52, 10), (53, 5)]),
            (209502, [(0, 0); 3]),
        ] {
            assert!(s.send_mail(ACC, "x", "", &good(id, options), 1).is_err());
        }
        assert!(s.send_mail(ACC, "x", "", &good(120011, [(52, 6), (0, 0), (0, 0)]), 1).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_claim_changes_nothing() {
        let (dir, s) = store("refused");
        let good = s.send_mail(ACC, "a", "", &[Good::Gold(5)], 1).unwrap();
        let full = s.send_mail(ACC, "b", "", &[Good::Gold(i64::MAX - 10)], 1).unwrap();
        assert_eq!(refused(s.claim_mails(ACC, &[full])), GameError::TooMuchGold);
        assert_eq!(refused(s.claim_mails(ACC, &[good, 12345])), GameError::UnknownMail);
        assert_eq!(refused(s.claim_mails(ACC, &[])), GameError::UnknownMail);
        assert_eq!(refused(s.claim_mails(ACC, &(0..101).collect::<Vec<_>>())), GameError::TooManyMails);
        s.connect().unwrap().execute("UPDATE mails SET rewards_json = '?' WHERE mail_idx = ?1", [full]).unwrap();
        assert_eq!(refused(s.claim_mails(ACC, &[full])), GameError::BrokenMail);
        assert_eq!((s.current_wealth(ACC).unwrap().gold, s.mail_count(ACC).unwrap()), (15_000, 2));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn one_impossible_mail_does_not_block_the_others() {
        let (dir, s) = store("blocked");
        let send = |goods: &[Good]| s.send_mail(ACC, "m", "", goods, 1).unwrap();
        let huge = send(&[Good::CashFree(i32::MAX)]);
        let broken = send(&[Good::Gold(1)]);
        s.connect().unwrap().execute("UPDATE mails SET rewards_json = '?' WHERE mail_idx = ?1", [broken]).unwrap();
        let (gold, item) = (send(&[Good::Gold(5)]), send(&[Good::Item { id: 13, count: 2 }]));
        let paid = s.claim_mails(ACC, &[huge, broken, gold, item]).unwrap();
        assert_eq!(paid.done, [gold, item]);
        assert_eq!((paid.changes.wealth.changed_gold, paid.changes.items[0].count), (5, 2));
        assert_eq!(s.mail_count(ACC).unwrap(), 2, "the others stay in the mailbox");
        assert_eq!(refused(s.claim_mails(ACC, &[huge, broken])), GameError::BrokenMail);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_full_mailbox_shows_the_rest_once_there_is_room() {
        let (dir, s) = store("full");
        for _ in 0..=MAILBOX_SIZE {
            s.send_mail(ACC, "m", "", &[Good::Gold(1)], 1).unwrap();
        }
        let shown: Vec<_> = s.list_mails(ACC).unwrap().iter().map(|m| m.mail_idx).collect();
        assert_eq!(shown.len(), MAILBOX_SIZE);
        assert_eq!(s.claim_mails(ACC, &shown).unwrap().changes.wealth.changed_gold, 100);
        assert_eq!(s.list_mails(ACC).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn e19_a_clock_set_back_does_not_reuse_mail_numbers() {
        let (dir, s) = store("clock");
        let first = s.send_mail(ACC, "a", "", &[], 1).unwrap();
        let ahead = first + 400 * DAY_MS;
        s.connect().unwrap().execute("UPDATE mails SET mail_idx = ?1", [ahead]).unwrap();
        assert_eq!(s.send_mail(ACC, "b", "", &[], 1).unwrap(), ahead + 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_mails_are_hidden_and_skipped() {
        let (dir, s) = store("expired");
        let old = s.send_mail(ACC, "old", "", &[Good::Gold(5)], 1).unwrap();
        let new = s.send_mail(ACC, "new", "", &[], 1).unwrap();
        s.connect().unwrap().execute("UPDATE mails SET expire_at_ms = 1 WHERE mail_idx = ?1", [old]).unwrap();
        assert_eq!(s.mail_count(ACC).unwrap(), 1);
        assert_eq!(refused(s.claim_mails(ACC, &[old])), GameError::UnknownMail);
        assert_eq!(s.claim_mails(ACC, &[old, new]).unwrap().done, vec![new]);
        assert_eq!(s.current_wealth(ACC).unwrap().gold, 15_000);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mail_that_expires_in_the_open_mailbox_still_pays() {
        let (dir, s) = store("late");
        let idx = s.send_mail(ACC, "x", "", &[Good::Gold(5)], 1).unwrap();
        s.connect().unwrap().execute("UPDATE mails SET expire_at_ms = ?1", [now_ms() - 1000]).unwrap();
        assert_eq!(s.mail_count(ACC).unwrap(), 0);
        assert_eq!(s.claim_mails(ACC, &[idx]).unwrap().done, vec![idx]);
        assert_eq!(s.current_wealth(ACC).unwrap().gold, 15_005);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn impossible_mails_are_not_sent() {
        let (dir, s) = store("impossible");
        let item = |id, count| Good::Item { id, count };
        assert_eq!(refused(s.send_mail(ACC, "x", "", &[item(987_654, 1)], 1)), GameError::UnknownItem);
        assert_eq!(refused(s.send_mail(ACC, "x", "", &[item(13, 0)], 1)), GameError::InvalidValues);
        assert_eq!(refused(s.send_mail(ACC, "x", "", &[Good::Gold(-1)], 1)), GameError::InvalidValues);
        assert_eq!(refused(s.send_mail(ACC, "x", "", &[Good::Gold(i64::MAX); 2], 1)), GameError::InvalidValues);
        assert_eq!(s.mail_count(ACC).unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mail_numbers_are_never_reused() {
        let (dir, s) = store("numbers");
        let a = s.send_mail(ACC, "a", "", &[], 1).unwrap();
        let b = s.send_mail(ACC, "b", "", &[Good::Gold(7)], 1).unwrap();
        assert!(b > a);
        let backup = s.create_backup(BackupKind::Manual).unwrap();
        s.claim_mails(ACC, &[a, b]).unwrap();
        s.restore_backup(&backup).unwrap();
        let list = s.list_mails(ACC).unwrap();
        assert!(list.len() == 2 && list.iter().all(|m| m.mail_idx > b), "the client has read {a} and {b}");
        assert_eq!(s.claim_mails(ACC, &[list[0].mail_idx]).unwrap().changes.wealth.changed_gold, 7);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn spending_more_than_owned_is_refused() {
        let (dir, s) = store("spend");
        let uid = s.get_or_create_account(ACC, "c").unwrap().uid;
        let mut conn = s.connect().unwrap();
        let tx = conn.transaction().unwrap();
        ledger::grant(&tx, uid, &[Good::Item { id: 13, count: 3 }]).unwrap();
        let left = ledger::consume(&tx, uid, &[Good::Gold(5000), Good::Item { id: 13, count: 3 }]).unwrap();
        assert_eq!((left.wealth.gold, left.wealth.changed_gold), (10_000, -5000));
        assert_eq!((left.items[0].count, left.items[0].changed_count), (0, -3));
        assert_eq!(refused(ledger::consume(&tx, uid, &[Good::Item { id: 13, count: 1 }])), GameError::NotEnoughItems);
        assert_eq!(refused(ledger::consume(&tx, uid, &[Good::Gold(10_001)])), GameError::NotEnoughGold);
        assert_eq!(refused(ledger::consume(&tx, uid, &[Good::Cash(3001)])), GameError::NotEnoughCash);
        assert_eq!(refused(ledger::grant(&tx, uid, &[Good::Cash(i32::MAX)])), GameError::TooMuchPaidCash);
        drop(tx);
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
}
