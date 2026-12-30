//! Hook 7: the live event the player chose in the launcher.
//! The client opens events by the dates in its own tables. While it reads the rows of these tables, the dates the local
//! server names are put in. Everything else then follows by itself: page, banner, timers, shops and challenges.
//!
//! The game's files are not touched. If this fails, or no event was chosen, the original calendar counts.

use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

const DATA_IMAGE: &str = "GentleManiac.GameData.dll";
const DATA_NAMESPACE: &str = "GentleManiac.DataTable";
const PATH: &str = "/patch/event-dates";
const PATIENCE: Duration = Duration::from_secs(3);
const MAX_ANSWER: u64 = 64 << 10;
const MAX_NAME: usize = 100;

/// `T Deserialize(ref MessagePackReader, MessagePackSerializerOptions)`
type ReadRowFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *const Il2CppMethodInfo) -> *mut c_void;

/// `List<T>` of objects in memory.
#[repr(C)]
struct ObjectList {
    header: [usize; 2],
    items: *mut ObjectArray,
    size: i32,
    version: i32,
}

#[repr(C)]
struct ObjectArray {
    header: [usize; 3],
    capacity: usize,
    first: *mut c_void,
}

struct Context {
    api: Il2CppApi,
    server: String,
    /// Offsets of the numbers that name a row.
    event_id: usize,
    shop_event: usize,
    shop_id: usize,
    challenge: Rounds,
    defence: Rounds,
    stage_id: usize,
    stage_needs: usize,
    stage_dungeon: usize,
    rows: Rows,
    prizes: Prizes,
}

/// Where a stage of the defence battles has its numbers.
struct Rows {
    round: usize,
    stage: usize,
}

/// What reads its texts.
const STAGE_TEXTS: [&str; 5] = [
    "get_DWStageName",
    "get_DWDescription",
    "get_StageEventBasicGoalUIText",
    "get_StageEventFirstDefeatGoalUIText",
    "get_StageEventSecondDefeatGoalUIText",
];

/// Where a reward of the defence battles has its numbers and its goal.
struct Prizes {
    round: usize,
    number: usize,
    ware: usize,
    goal: usize,
}

/// Where a row has its event and its list of rounds, and a round its stage.
struct Rounds {
    event: usize,
    list: usize,
    stage: usize,
    reward: usize,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static DATES: OnceLock<Vec<Line>> = OnceLock::new();
/// The page the tables name for the chosen event, if the game no longer has it.
static OWN_PAGE: OnceLock<String> = OnceLock::new();
static ORIG_EVENT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_SHOP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_CHALLENGE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_DEFENCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_STAGE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_DEFENCE_STAGE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_DEFENCE_PRIZE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("event_dates");

/// One line of the answer of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    /// Start, end and end of the shops.
    Event {
        id: i32,
        dates: [String; 3],
    },
    Attendance {
        event: i32,
        days: i32,
    },
    Shop {
        event: i32,
        id: i32,
        start: String,
    },
    /// The page of another event, in case the one of its own cannot be had.
    Page {
        id: i32,
        prefab: String,
        look: Look,
    },
    /// Where the original pages are that the game no longer has.
    Files(String),
    /// The back story that has the stages of an event without a map; 0 if there is none.
    Story {
        event: i32,
        id: i32,
    },
    /// The stage of a back story that needs nothing before it, because the event starts there.
    Entry(i32),
    /// The rounds count from 1.
    Challenge {
        event: i32,
        round: usize,
        start: String,
    },
    Defence {
        event: i32,
        round: usize,
        start: String,
    },
    /// Stages of a later round of defence battles that belong to the first one now. `ids` are the numbers of both rounds in the tables.
    Rows {
        ids: [i32; 2],
        stages: i32,
    },
    /// The same for its rewards.
    Prizes {
        ids: [i32; 2],
        numbers: i32,
        points: i32,
    },
}

/// What an event shows on the page of another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The numbers of its picture and its logo; 0 if there is none.
    pub background: u16,
    pub logo: u16,
    pub name: String,
}

/// `2026-12-25 10:00:00`
fn is_date(text: &str) -> bool {
    let shape: String = text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    shape == "0000-00-00 00:00:00"
}

/// `None` if any line is not understood: half of the dates would be worse than none.
fn parse(text: &str) -> Option<Vec<Line>> {
    let line = |line: &str| {
        let parts: Vec<&str> = line.split('\t').collect();
        let number = |i: usize| parts.get(i)?.parse().ok();
        let date = |i: usize| parts.get(i).filter(|d| is_date(d)).map(|d| d.to_string());
        Some(match (parts[0], parts.len()) {
            ("event", 5) => Line::Event { id: number(1)?, dates: [date(2)?, date(3)?, date(4)?] },
            ("page", 6) => Line::Page {
                id: number(1)?,
                prefab: parts[2].to_string(),
                look: Look {
                    background: u16::try_from(number(3)?).ok()?,
                    logo: u16::try_from(number(4)?).ok()?,
                    name: parts[5].to_string(),
                },
            },
            ("attendance", 3) => Line::Attendance { event: number(1)?, days: number(2)? },
            ("story", 3) => Line::Story { event: number(1)?, id: number(2)? },
            ("entry", 2) => Line::Entry(number(1)?),
            ("files", 2) => Line::Files(parts[1].to_string()),
            ("shop", 4) => Line::Shop { event: number(1)?, id: number(2)?, start: date(3)? },
            ("challenge", 4) => Line::Challenge { event: number(1)?, round: number(2)? as usize, start: date(3)? },
            ("defence", 4) => Line::Defence { event: number(1)?, round: number(2)? as usize, start: date(3)? },
            ("rows", 4) => Line::Rows { ids: [number(1)?, number(2)?], stages: number(3)? },
            ("prizes", 5) => Line::Prizes { ids: [number(1)?, number(2)?], numbers: number(3)?, points: number(4)? },
            _ => return None,
        })
    };
    text.lines().map(line).collect()
}

/// Asks the local server for a short text.
pub(super) fn ask(server: &str, path: &str) -> Result<String, String> {
    let host = server.strip_prefix("http://").unwrap_or(server);
    let address = host.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let answer = || -> std::io::Result<String> {
        let mut stream = TcpStream::connect_timeout(&address, PATIENCE)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        write!(stream, "GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n")?;
        let mut text = String::new();
        stream.take(MAX_ANSWER).read_to_string(&mut text)?;
        Ok(text)
    };
    body(&answer().map_err(|e| e.to_string())?).map(str::to_string)
}

fn body(answer: &str) -> Result<&str, String> {
    let (head, body) = answer.split_once("\r\n\r\n").ok_or("no answer")?;
    let status = head.lines().next().unwrap_or_default();
    if status.split(' ').nth(1) == Some("200") {
        Ok(body)
    } else {
        Err(status.to_string())
    }
}

/// Asked once, by the first row that is read. By then the game has already talked to the server.
fn dates(server: &str) -> &'static [Line] {
    DATES.get_or_init(|| {
        let answer = ask(server, PATH).or_else(|_| ask(server, PATH));
        match answer.and_then(|text| parse(&text).ok_or("cannot understand the answer".into())) {
            Ok(lines) => {
                logger::log_line("event_dates", &format!("OK: {} dates from the server", lines.len()));
                lines
            }
            Err(e) => {
                logger::log_line("event_dates", &format!("original calendar: {e}"));
                Vec::new()
            }
        }
    })
}

/// Whether the chosen event has no end. The server sends dates only for such an event.
pub fn is_permanent() -> bool {
    DATES.get().is_some_and(|lines| !lines.is_empty())
}

/// How many points more a reward needs since its round was joined to the first one. `key` is that of one of its texts,
/// such as `LiveEventDWReward.DWReward.Name.6.1`, and still has the old number of the round.
pub fn moved_points(key: &str) -> Option<i32> {
    moved_points_in(DATES.get()?, key)
}

fn moved_points_in(lines: &[Line], key: &str) -> Option<i32> {
    let id: i32 = key.strip_prefix("LiveEventDWReward.")?.split('.').nth(2)?.parse().ok()?;
    lines.iter().find_map(|line| match line {
        Line::Prizes { ids: [old, _], points, .. } if *old == id => Some(*points),
        _ => None,
    })
}

/// For an event whose own page is gone.
pub fn own_look(event: i32) -> Option<&'static Look> {
    DATES.get()?.iter().find_map(|line| match line {
        Line::Page { id, look, .. } if *id == event => Some(look),
        _ => None,
    })
}

/// The page to borrow if `page` is the one of the chosen event and gone.
pub fn borrowed_page(page: &str) -> Option<&'static str> {
    let is_own = OWN_PAGE.get().is_some_and(|own| own == page);
    DATES.get()?.iter().filter(|_| is_own).find_map(|line| match line {
        Line::Page { prefab, .. } => Some(prefab.as_str()),
        _ => None,
    })
}

/// The chosen event if its page is gone from the game.
pub fn without_page() -> Option<i32> {
    DATES.get()?.iter().find_map(|line| if let Line::Page { id, .. } = line { Some(*id) } else { None })
}

/// The folder with the original pages.
pub fn page_files() -> Option<&'static str> {
    DATES.get()?.iter().find_map(|line| if let Line::Files(folder) = line { Some(folder.as_str()) } else { None })
}

/// `None` if the event has a map of its own.
pub fn back_story(event: i32) -> Option<i32> {
    DATES.get()?.iter().find_map(|line| match line {
        Line::Story { event: wanted, id } if *wanted == event => Some(*id),
        _ => None,
    })
}

/// How many days of attendance the chosen event has; 0 for the original calendar.
pub fn attendance_days() -> i32 {
    let days = |line: &Line| if let Line::Attendance { days, .. } = line { *days } else { 0 };
    DATES.get().map_or(0, |lines| lines.iter().map(days).max().unwrap_or(0))
}

pub fn has_challenge(event: i32) -> bool {
    let is_round = |line: &Line| matches!(line, Line::Challenge { event: id, .. } if *id == event);
    DATES.get().is_some_and(|lines| lines.iter().any(is_round))
}

unsafe fn number(object: *mut c_void, offset: usize) -> i32 {
    object.byte_add(offset).cast::<i32>().read()
}

unsafe fn put(c: &Context, object: *mut c_void, setter: &str, value: &str) {
    let text = c.api.new_string(value);
    if !text.is_null() {
        c.api.invoke(object, setter, &mut [text]);
    }
}

unsafe fn set_event(c: &Context, row: *mut c_void) {
    let id = number(row, c.event_id);
    for line in dates(&c.server) {
        match line {
            Line::Event { id: wanted, dates: [start, end, shop_end] } if *wanted == id => {
                put(c, row, "set_LiveEventStartDate", start);
                put(c, row, "set_LiveEventPlayEndDate", end);
                put(c, row, "set_LiveEventShopEndDate", shop_end);
            }
            Line::Page { id: wanted, .. } if *wanted == id => {
                let page = c.api.invoke(row, "get_LiveEventPagePrefabFileName", &mut []);
                if let Some(page) = page.and_then(|p| Il2CppApi::read_string(p.cast(), MAX_NAME)) {
                    let _ = OWN_PAGE.set(page);
                }
            }
            _ => {}
        }
    }
}

unsafe fn set_shop(c: &Context, row: *mut c_void) {
    let place = (number(row, c.shop_event), number(row, c.shop_id));
    for line in dates(&c.server) {
        if let Line::Shop { event, id, start } = line {
            if (*event, *id) == place {
                put(c, row, "set_EventShopStartDate", start);
            }
        }
    }
}

unsafe fn change(object: *mut c_void, offset: usize, change: impl Fn(i32) -> i32) {
    let place = object.byte_add(offset).cast::<i32>();
    place.write(change(place.read()));
}

unsafe fn set_challenge(c: &Context, row: *mut c_void) {
    set_rounds(c, row, &c.challenge, |line| match line {
        Line::Challenge { event, round, start } => Some((*event, *round, start)),
        _ => None,
    });
}

unsafe fn set_defence(c: &Context, row: *mut c_void) {
    set_rounds(c, row, &c.defence, |line| match line {
        Line::Defence { event, round, start } => Some((*event, *round, start)),
        _ => None,
    });
}

unsafe fn set_rounds(c: &Context, row: *mut c_void, at: &Rounds, read: fn(&Line) -> Option<(i32, usize, &String)>) {
    let id = number(row, at.event);
    let list = row.byte_add(at.list).cast::<*mut ObjectList>().read();
    let Some(list) = list.as_ref() else { return };
    let Some(items) = list.items.as_ref() else { return };
    let size = usize::try_from(list.size).unwrap_or(0).min(items.capacity);
    let groups = std::slice::from_raw_parts(&raw const items.first, size);
    // Places without a stage are not used.
    let used = groups.iter().copied().filter(|g| !g.is_null() && number(*g, at.stage) != 0);
    let starts: Vec<_> = dates(&c.server).iter().filter_map(read).filter(|(event, ..)| *event == id).collect();
    if starts.is_empty() {
        return;
    }
    for (group, number) in used.zip(1..) {
        match starts.iter().find(|(_, round, _)| *round == number) {
            Some((.., start)) => put(c, group, "set_Date", start),
            // It was joined to the first round. Now it looks like the places that are not used.
            None => {
                c.api.invoke(group, "set_Date", &mut [null_mut()]);
                change(group, at.stage, |_| 0);
                change(group, at.reward, |_| 0);
            }
        }
    }
}

unsafe fn set_defence_stage(c: &Context, row: *mut c_void) {
    let id = number(row, c.rows.round);
    for line in dates(&c.server) {
        let Line::Rows { ids: [old, new], stages } = line else { continue };
        if *old != id {
            continue;
        }
        // The first look at a text saves its key, which is made of the numbers.
        for getter in STAGE_TEXTS {
            c.api.invoke(row, getter, &mut []);
        }
        change(row, c.rows.round, |_| *new);
        change(row, c.rows.stage, |stage| stage + stages);
        return;
    }
}

unsafe fn set_defence_prize(c: &Context, row: *mut c_void) {
    let id = number(row, c.prizes.round);
    let ware = row.byte_add(c.prizes.ware).cast::<*mut c_void>().read();
    for line in dates(&c.server) {
        let Line::Prizes { ids: [old, new], numbers, points } = line else { continue };
        if *old == id && !ware.is_null() {
            change(row, c.prizes.round, |_| *new);
            change(row, c.prizes.number, |number| number + numbers);
            change(ware, c.prizes.goal, |goal| goal + points);
            return;
        }
    }
}

unsafe fn set_stage(c: &Context, row: *mut c_void) {
    let id = number(row, c.stage_id);
    if !dates(&c.server).contains(&Line::Entry(id)) {
        return;
    }
    row.byte_add(c.stage_dungeon).cast::<i32>().write(0);
    // A list of plain numbers. The game takes a 0 in the first place for "nothing".
    let list = row.byte_add(c.stage_needs).cast::<*mut ObjectList>().read();
    if let Some(items) = list.as_ref().filter(|l| l.size > 0).and_then(|l| l.items.as_mut()) {
        (&raw mut items.first).cast::<i32>().write(0);
    }
}

/// The unwinding ABI lets an exception of the game pass through.
macro_rules! detour {
    ($name:ident, $original:ident, $change:ident) => {
        unsafe extern "system-unwind" fn $name(
            this: *mut c_void,
            reader: *mut c_void,
            options: *mut c_void,
            method: *const Il2CppMethodInfo,
        ) -> *mut c_void {
            let _guard = HookGuard::enter();
            let original: ReadRowFn = std::mem::transmute($original.load(Ordering::Acquire));
            let row = original(this, reader, options, method);
            if let (Some(c), false) = (CONTEXT.get(), row.is_null()) {
                guarded(&FUSE, (), || $change(c, row));
            }
            row
        }
    };
}

detour!(read_event, ORIG_EVENT, set_event);
detour!(read_shop, ORIG_SHOP, set_shop);
detour!(read_challenge, ORIG_CHALLENGE, set_challenge);
detour!(read_defence, ORIG_DEFENCE, set_defence);
detour!(read_stage, ORIG_STAGE, set_stage);
detour!(read_defence_stage, ORIG_DEFENCE_STAGE, set_defence_stage);
detour!(read_defence_prize, ORIG_DEFENCE_PRIZE, set_defence_prize);

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain, server: &str) -> bool {
    if api.find_image(dom, DATA_IMAGE).is_none() {
        return false;
    }
    if let Err(missing) = try_install(api, dom, server) {
        logger::log_line("event_dates", &format!("skip, original calendar: {missing}"));
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain, server: &str) -> Result<(), String> {
    let offset = |class: &str, field: &str| {
        let row = api.find_class(dom, DATA_IMAGE, DATA_NAMESPACE, class);
        row.and_then(|c| api.find_field_offset(c, field)).ok_or(format!("{class}.{field} not found"))
    };
    let context = Context {
        api: *api,
        server: server.to_string(),
        event_id: offset("LiveEvent", "<LiveEventID>k__BackingField")?,
        shop_event: offset("LiveEventShop", "<LiveEventID>k__BackingField")?,
        shop_id: offset("LiveEventShop", "<EventShopID>k__BackingField")?,
        challenge: Rounds {
            event: offset("LiveEventSB", "<LiveEventID>k__BackingField")?,
            list: offset("LiveEventSB", "_sbstartGroup")?,
            stage: offset("SBStartGroup", "<StageID>k__BackingField")?,
            reward: offset("SBStartGroup", "<LiveEventSBRewardID>k__BackingField")?,
        },
        defence: Rounds {
            event: offset("LiveEventDW", "<LiveEventID>k__BackingField")?,
            list: offset("LiveEventDW", "_dwstartGroup")?,
            stage: offset("DWStartGroup", "<StageID>k__BackingField")?,
            reward: offset("DWStartGroup", "<LiveEventDWRewardID>k__BackingField")?,
        },
        stage_id: offset("StageEvent", "<StageEventID>k__BackingField")?,
        stage_needs: offset("StageEvent", "_stageEventRequiredRewardEventID")?,
        stage_dungeon: offset("StageEvent", "<StageEventRequiredDungeonID>k__BackingField")?,
        rows: Rows {
            round: offset("LiveEventDWStage", "<LiveEventDWStageID>k__BackingField")?,
            stage: offset("LiveEventDWStage", "<LiveEventDWStageGroupKey>k__BackingField")?,
        },
        prizes: Prizes {
            round: offset("LiveEventDWReward", "<LiveEventDWRewardID>k__BackingField")?,
            number: offset("LiveEventDWReward", "<LiveEventDWRewardNumbers>k__BackingField")?,
            ware: offset("LiveEventDWReward", "<DWReward>k__BackingField")?,
            goal: offset("SpeciaBattleTrainingReward", "<Goal>k__BackingField")?,
        },
    };
    let _ = CONTEXT.set(context);
    let hooks = [
        ("LiveEventFormatter", read_event as *mut c_void, &ORIG_EVENT),
        ("LiveEventShopFormatter", read_shop as *mut c_void, &ORIG_SHOP),
        ("LiveEventSBFormatter", read_challenge as *mut c_void, &ORIG_CHALLENGE),
        ("LiveEventDWFormatter", read_defence as *mut c_void, &ORIG_DEFENCE),
        ("StageEventFormatter", read_stage as *mut c_void, &ORIG_STAGE),
        ("LiveEventDWStageFormatter", read_defence_stage as *mut c_void, &ORIG_DEFENCE_STAGE),
        ("LiveEventDWRewardFormatter", read_defence_prize as *mut c_void, &ORIG_DEFENCE_PRIZE),
    ];
    let mut targets = Vec::new();
    for (class, detour, original) in hooks {
        let formatter = api.find_nested_class(dom, DATA_IMAGE, "DataTable", class);
        let method = formatter.and_then(|c| api.find_method(c, "Deserialize", 2));
        let (_, target) = method.ok_or(format!("{class}.Deserialize not found"))?;
        targets.push((class, target, detour, original));
    }
    // All of them or none.
    for (class, target, detour, original) in &targets {
        let trampoline = MinHook::create_hook(*target, *detour).map_err(|e| format!("cannot hook {class}: {e:?}"))?;
        original.store(trampoline, Ordering::Release);
    }
    for (i, (class, target, ..)) in targets.iter().enumerate() {
        if let Err(e) = MinHook::enable_hook(*target) {
            for (_, enabled, ..) in &targets[..i] {
                let _ = MinHook::disable_hook(*enabled);
            }
            return Err(format!("cannot hook {class}: {e:?}"));
        }
    }
    logger::log_line("event_dates", "OK: hooked the tables of the live events");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read_line_by_line() {
        let date = "2026-12-25 10:00:00".to_string();
        let text = format!(
            "event\t20\t{date}\t{date}\t{date}\nshop\t20\t1\t{date}\nchallenge\t20\t2\t{date}\npage\t9\tP\t7\t8\tN\nattendance\t9\t28\nfiles\tC:\\a b\nstory\t9\t1\nentry\t7001\ndefence\t33\t2\t{date}\nrows\t6\t5\t3\nprizes\t6\t5\t15\t60"
        );
        let lines = parse(&text).unwrap();
        assert_eq!(lines[0], Line::Event { id: 20, dates: [date.clone(), date.clone(), date.clone()] });
        assert_eq!(lines[1], Line::Shop { event: 20, id: 1, start: date.clone() });
        assert_eq!(lines[2], Line::Challenge { event: 20, round: 2, start: date.clone() });
        assert_eq!(
            lines[3],
            Line::Page { id: 9, prefab: "P".into(), look: Look { background: 7, logo: 8, name: "N".into() } }
        );
        assert_eq!(lines[4], Line::Attendance { event: 9, days: 28 });
        assert_eq!(lines[5], Line::Files("C:\\a b".into()));
        assert_eq!(lines[6], Line::Story { event: 9, id: 1 });
        assert_eq!(lines[7], Line::Entry(7001));
        assert_eq!(lines[8], Line::Defence { event: 33, round: 2, start: date });
        assert_eq!(lines[9], Line::Rows { ids: [6, 5], stages: 3 });
        assert_eq!(lines[10], Line::Prizes { ids: [6, 5], numbers: 15, points: 60 });
        assert_eq!(moved_points_in(&lines, "LiveEventDWReward.DWReward.Name.6.1"), Some(60));
        for other in ["LiveEventDWReward.DWReward.Name.5.1", "LiveEventSBReward.SBReward.Name.6.1", "a.b", ""] {
            assert_eq!(moved_points_in(&lines, other), None, "{other}");
        }
        assert_eq!(parse("rows\tother\t34\t33"), None);
        assert_eq!(parse(""), Some(vec![]));
        for broken in ["event\t20", "shop\t20\t1\ttomorrow", "shop\tx\t1\t2026-12-25 10:00:00", "<html>", "a\n\nb"] {
            assert_eq!(parse(broken), None, "{broken}");
        }
    }

    #[test]
    fn only_a_good_answer_counts() {
        assert_eq!(body("HTTP/1.0 200 OK\r\na: b\r\n\r\nevent"), Ok("event"));
        assert!(body("HTTP/1.0 404 Not Found\r\n\r\nevent").is_err());
        assert!(body("").is_err());
        assert!(ask("http://127.0.0.1:1", PATH).is_err());
    }

    #[test]
    fn lists_of_the_game_have_this_layout() {
        assert_eq!(std::mem::offset_of!(ObjectList, items), 0x10);
        assert_eq!(std::mem::offset_of!(ObjectList, size), 0x18);
        assert_eq!(std::mem::offset_of!(ObjectArray, capacity), 0x18);
        assert_eq!(std::mem::offset_of!(ObjectArray, first), 0x20);
    }
}
