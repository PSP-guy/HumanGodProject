//! News for a running game. The client has no request for them: every answer can carry them in its `ResponseResult`.
//! The first answer after the daily reset tells of the new day, and each answer tells which missions it moved.

use std::io::Cursor;
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use hw_core::dto::{
    ChangedAchievementData, ChangedGrowthMissionData, ChangedLiveEventAchievementData, LiveEventMissionNodeData,
    MissionNodeData, ResetContentsData, ResponseResult,
};
use hw_core::reset_clock::{day_number, day_start_ms, next_monthly_reset_ms, week_number};
use hw_core::storage::mission_ops::Counts;
use hw_core::storage::now_ms;

use crate::routes::shop::list;
use crate::{SharedState, DEFAULT_ACCOUNT};

#[derive(Clone)]
struct Known {
    day: i64,
    counts: Counts,
}

/// What the client was told last. Nothing is known while it stands at the title, and after a start of the server in the
/// middle of a game. The client gets stuck on news before it has loaded a save.
#[derive(Default)]
pub struct Told(Mutex<Option<Known>>);

impl Told {
    /// Whether the client still lives in an older day (or week) than the server.
    pub fn is_outdated(&self, weekly: bool) -> bool {
        let Some(day) = self.lock().as_ref().map(|known| known.day) else { return false };
        let now = now_ms();
        if weekly {
            week_number(day_start_ms(day)) != week_number(now)
        } else {
            day != day_number(now)
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Known>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Adds the news to an answer. An answer that cannot carry them goes out as it is, and a later one brings them.
pub async fn announce(State(state): State<SharedState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let has_save = !path.starts_with("/auth/") && !path.starts_with("/entrance/");
    let resp = next.run(req).await;
    if resp.headers().get(header::CONTENT_TYPE).is_none_or(|t| t != "application/x-msgpack") {
        return resp;
    }
    let (head, body) = resp.into_parts();
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let body = add_news(&state, has_save, &body).unwrap_or_else(|e| {
        tracing::error!("the news could not be told: {e:#}");
        body.to_vec()
    });
    let mut resp = Response::from_parts(head, Body::from(body));
    resp.headers_mut().remove(header::CONTENT_LENGTH);
    resp
}

/// `has_save` is false for the title and the login, which brings everything itself.
fn add_news(state: &SharedState, has_save: bool, body: &[u8]) -> Result<Vec<u8>> {
    let mut told = state.told.lock();
    let now = now_ms();
    let today = day_number(now);
    let Some(known) = told.as_ref().filter(|_| has_save) else {
        *told = Some(Known { day: today, counts: state.store.load_counts(DEFAULT_ACCOUNT)? });
        return Ok(body.to_vec());
    };
    let is_new_day = known.day != today;
    if is_new_day {
        state.store.visit(DEFAULT_ACCOUNT)?;
    }
    let mut counts = state.store.load_counts(DEFAULT_ACCOUNT)?;
    let mut old = known.counts.clone();
    let reset = is_new_day.then(|| new_day(state, known.day, now)).transpose()?;
    if let Some(reset) = &reset {
        // The client empties these missions itself; the next answer brings what already counts again.
        (old.daily, counts.daily) = Default::default();
        (old.event_daily, counts.event_daily) = Default::default();
        if reset.is_weekly_reset {
            (old.weekly, counts.weekly) = Default::default();
        }
    }
    let changed = counts.since(&old);
    if reset.is_none() && changed == Counts::default() {
        return Ok(body.to_vec());
    }
    let news = insert(body, |result| {
        result.reset_contents_datas = reset.map(|r| vec![Some(Box::new(r))]);
        tell(result, changed);
    })?;
    if news.is_some() {
        *told = Some(Known { day: today, counts });
    }
    Ok(news.unwrap_or_else(|| body.to_vec()))
}

fn new_day(state: &SharedState, old_day: i64, now: i64) -> Result<ResetContentsData> {
    let bundle = state.store.load_account_bundle(DEFAULT_ACCOUNT)?;
    let old = day_start_ms(old_day);
    let is_weekly_reset = week_number(old) != week_number(now);
    Ok(ResetContentsData {
        daily_reset_time: day_start_ms(day_number(now)),
        is_daily_reset: true,
        is_weekly_reset,
        is_monthly_reset: next_monthly_reset_ms(old) <= now,
        reset_contents_ticket_datas: list(bundle.stages.tickets),
        reset_daily_spawn_shop_data: Some(Box::new(bundle.shop.daily)),
        daily_stage_event_datas: list(bundle.stages.daily),
        deep_crack_explore_data: list(is_weekly_reset.then_some(bundle.stages.deep_crack).into_iter().collect()),
    })
}

/// Lists without changes stay null.
fn tell(result: &mut ResponseResult, changed: Counts) {
    fn rows<K, T>(counts: impl IntoIterator<Item = (K, i32)>, row: fn(K, i32) -> T) -> Option<Vec<Option<Box<T>>>> {
        let rows: Vec<_> = counts.into_iter().map(|(id, count)| row(id, count)).collect();
        (!rows.is_empty()).then(|| list(rows)).flatten()
    }
    let achievement = |achievement_id, count| ChangedAchievementData { achievement_id, count };
    let mission = |mission_id, count| MissionNodeData { mission_id, count };
    result.changed_daily_mission_datas = rows(changed.daily, mission);
    result.changed_weekly_mission_datas = rows(changed.weekly, mission);
    result.changed_achievement_datas = rows(changed.achievements, achievement);
    result.changed_beginner_achievement_datas = rows(changed.beginner, achievement);
    result.changed_live_event_mission_node_datas =
        rows(changed.event_daily, |(live_event_table_id, mission_id), count| LiveEventMissionNodeData {
            live_event_table_id,
            mission_id,
            count,
        });
    result.changed_live_event_achievement_datas = rows(changed.event_achievements, |(event, id), count| {
        ChangedLiveEventAchievementData { live_event_table_id: event, event_achievement_table_id: id, count }
    });
    result.changed_growth_mission_datas = rows(changed.growth, |(board, cell), cur_count| ChangedGrowthMissionData {
        growth_mission_table_id: board,
        growth_mission_list_table_id: cell,
        cur_count,
    });
}

/// Changes the first element of an answer. `None` if the answer is a refusal.
fn insert(body: &[u8], change: impl FnOnce(&mut ResponseResult)) -> Result<Option<Vec<u8>>> {
    let start = match body.first() {
        Some(0x91..=0x9f) => 1,
        Some(0xdc) => 3,
        _ => return Ok(None),
    };
    let mut rest = rmp_serde::Deserializer::new(Cursor::new(&body[start..]));
    let Some(mut result) = Option::<ResponseResult>::deserialize(&mut rest)?.filter(|r| r.result) else {
        return Ok(None);
    };
    change(&mut result);
    let end = start + rest.position() as usize;
    Ok(Some([&body[..start], &rmp_serde::to_vec(&result)?, &body[end..]].concat()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hw_core::dto::{ResponseBuyContentsTicket, ResponsePktBase};
    use hw_core::sanitizer::{error_result, ok_result};

    #[test]
    fn news_travel_in_a_good_answer_and_leave_the_rest_alone() {
        let news = || ResetContentsData { is_daily_reset: true, ..Default::default() };
        let change = |result: &mut ResponseResult| result.reset_contents_datas = list(vec![news()]);
        let answer = ResponseBuyContentsTicket { result: ok_result(), buy_count: 3, ..Default::default() };
        let sent = insert(&rmp_serde::to_vec(&answer).unwrap(), change).unwrap().unwrap();
        let mut got: ResponseBuyContentsTicket = rmp_serde::from_slice(&sent).unwrap();
        let result = got.result.as_mut().unwrap();
        assert_eq!(result.reset_contents_datas.take(), list(vec![news()]));
        result.reset_contents_datas = answer.result.as_ref().unwrap().reset_contents_datas.clone();
        assert_eq!(got, answer);

        let refused = rmp_serde::to_vec(&ResponsePktBase { result: error_result(-1) }).unwrap();
        assert_eq!(insert(&refused, change).unwrap(), None);
        assert_eq!(insert(&[], change).unwrap(), None);
        assert!(insert(&[0x91, 0xc1], change).is_err());
    }

    #[test]
    fn only_changed_missions_are_told() {
        let mut result = ResponseResult::default();
        let changed = Counts { growth: [((74, 3), 5)].into(), weekly: [(2, 9)].into(), ..Default::default() };
        tell(&mut result, changed);
        assert_eq!(result.changed_weekly_mission_datas, list(vec![MissionNodeData { mission_id: 2, count: 9 }]));
        assert_eq!(result.changed_growth_mission_datas.unwrap()[0].as_ref().unwrap().cur_count, 5);
        assert!(result.changed_daily_mission_datas.is_none() && result.changed_achievement_datas.is_none());
    }

    #[test]
    fn a_late_claim_is_told_of_the_new_day() {
        let dir = std::env::temp_dir().join(format!("hw_news_{}", std::process::id()));
        let store = hw_core::storage::NormalizedStore::open(dir.join("t.db")).unwrap();
        let vfs = hw_vfs::AssetVfs::open(None, None).unwrap();
        let state = SharedState::new(crate::AppState::new(store, vfs, String::new(), None));
        let good = rmp_serde::to_vec(&ResponsePktBase { result: ok_result() }).unwrap();
        let refused = rmp_serde::to_vec(&ResponsePktBase { result: error_result(-1) }).unwrap();
        let told = |body: &[u8]| rmp_serde::from_slice::<ResponsePktBase>(body).unwrap().result.unwrap();
        assert_eq!(add_news(&state, false, &good).unwrap(), good, "the login needs no news");
        assert!(!state.told.is_outdated(false) && !state.told.is_outdated(true));

        state.told.lock().as_mut().unwrap().day -= 7;
        assert!(state.told.is_outdated(false) && state.told.is_outdated(true));
        // A refusal cannot carry the news, so they wait.
        assert_eq!(add_news(&state, true, &refused).unwrap(), refused);
        assert!(state.told.is_outdated(false));
        let reset = told(&add_news(&state, true, &good).unwrap()).reset_contents_datas.unwrap();
        let reset = reset[0].as_ref().unwrap();
        assert!(reset.is_daily_reset && reset.is_weekly_reset);
        assert!(!state.told.is_outdated(true));
        assert!(told(&add_news(&state, true, &good).unwrap()).reset_contents_datas.is_none());
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }
}
