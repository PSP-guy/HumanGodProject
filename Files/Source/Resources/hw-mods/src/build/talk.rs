//! Chats, for new heroes and for those of the game.

use std::collections::{BTreeMap, HashSet};

use anyhow::{ensure, Context, Result};
use rmpv::Value;
use serde_json::{json, Map, Value as Json};

use super::photos::SENT;
use super::{one, Work};
use crate::chat::{pictures, Chat, Message};
use crate::manifest::{Files, Text};

/// `FriendshipContentsTrigger`
pub(super) const AT_ONCE: i32 = 1;
const WITH_POINTS: i32 = 5;
const FINISH_CHAT: i32 = 10;
const EVENT_TRIGGER: i32 = 18;
/// A chat with one hero that ends with an event button ("退出聊天应用"), and the event that only pays.
const LIKE_CHAT: i32 = 97;
const LIKE_EVENT: i32 = 2;
const LIKE_REWARD: i32 = 10_002;
/// Vanilla templates for Archive Friendship Replay (`ReplayLove`) and Friendship Achievements (`LogGoalType = 20`).
const LIKE_REPLAY_HERO: i32 = 16;
const LIKE_REPLAY_LEVEL: i32 = 1;
const LIKE_FRIENDSHIP_ACHIEVEMENT: i32 = 61;
const ACHIEVEMENT_LOG_FRIENDSHIP: i32 = 20;
/// `ReplayEventType`
const REPLAY_NONE: i32 = 0;
const REPLAY_DIALOGUE: i32 = 1;
const REPLAY_CHAT: i32 = 3;
const REPLAY_SLOTS: usize = 6;
/// Rewards of the game have smaller numbers.
const REWARDS: i32 = 1_000_000;
/// Default action label for story-starting chats that did not specify `button:`.
const DEFAULT_STORY_BUTTON: &str = "前往约定地点";

pub(super) fn object(value: Json) -> Map<String, Json> {
    match value {
        Json::Object(columns) => columns,
        _ => Map::new(),
    }
}

fn is_event_chat(chat: &Chat) -> bool {
    chat.level.is_some() || chat.gold > 0 || chat.story.is_some() || chat.epilogue.is_some()
}

/// What the client keeps when the player always takes the first answer. It keeps only real choices.
fn default_answers(messages: &[Message]) -> Vec<usize> {
    let (mut kept, mut number) = (Vec::new(), 1usize);
    // Messages only lead forward, so there are never more steps than messages.
    for _ in messages {
        let Some(message) = number.checked_sub(1).and_then(|at| messages.get(at)) else { break };
        if message.answers.len() > 1 {
            kept.push(message.answers[0]);
        }
        number = message.answers.first().copied().unwrap_or(message.next);
    }
    kept
}

impl Work<'_> {
    /// All chats of a mod together, because one can follow another or serve as an event's post-story epilogue.
    pub(super) fn chats(&mut self, chats: &[Chat], files: &Files) -> Result<()> {
        for name in &pictures(chats)? {
            self.photo(SENT, name, files)?;
        }
        let by_id: BTreeMap<i32, &Chat> = chats.iter().map(|c| (c.id, c)).collect();
        let mut epilogues = HashSet::new();
        for chat in chats {
            if let Some(epi) = chat.epilogue {
                ensure!(epi != chat.id, "聊天 {} 的 epilogue 不能指向自己", chat.id);
                let target = by_id
                    .get(&epi)
                    .with_context(|| format!("聊天 {} 的剧情后话 {epi} 不存在", chat.id))?;
                ensure!(epilogues.insert(epi), "剧情后话 {epi} 被多个聊天重复使用");
                ensure!(
                    !is_event_chat(target)
                        && target.points.is_none()
                        && target.after.is_none()
                        && target.keyword.is_none(),
                    "剧情后话 {epi} 不能再设置 points、after、keyword、level、gold、story 或 epilogue"
                );
            }
        }
        let mut reward_next: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for chat in chats {
            if let Some(before) = chat.after {
                let prev = by_id
                    .get(&before)
                    .with_context(|| format!("聊天 {} 要接在 {before} 后面，但这个 Mod 里没有它", chat.id))?;
                if is_event_chat(prev) {
                    reward_next.entry(before).or_default().push(chat.id);
                }
            }
        }
        let mut new_achievements: BTreeMap<i32, (i32, BTreeMap<u8, i32>)> = BTreeMap::new();
        for chat in chats {
            let next = reward_next.get(&chat.id).map_or(&[][..], Vec::as_slice);
            let is_epilogue = epilogues.contains(&chat.id);
            let after_normal = chat.after.filter(|before| by_id.get(before).is_some_and(|p| !is_event_chat(p)));
            self.chat(chat, next, is_epilogue, after_normal, &mut new_achievements)
                .with_context(|| format!("聊天 {} 做不出来", chat.id))?;
        }
        for (hero, (ach_id, steps)) in new_achievements {
            let steps: Vec<[i32; 2]> = steps.into_iter().map(|(lv, gems)| [i32::from(lv), gems]).collect();
            self.tell_server(
                "mission",
                json!({"achievements": {ach_id.to_string(): {"goal": ACHIEVEMENT_LOG_FRIENDSHIP, "value": hero, "steps": steps}}}),
            );
        }
        Ok(())
    }

    fn chat(
        &mut self,
        chat: &Chat,
        next: &[i32],
        is_epilogue: bool,
        after_normal: Option<i32>,
        new_achievements: &mut BTreeMap<i32, (i32, BTreeMap<u8, i32>)>,
    ) -> Result<()> {
        let (id, hero) = (chat.id, chat.friend());
        let has_event = !is_epilogue && is_event_chat(chat);
        let event = if has_event { id } else { 0 };
        let show_button = has_event || is_epilogue;
        let room = self.room(chat.hero)?;
        // Epilogue chats only open inside their parent FriendshipEvent (`EventTrigger = 18`).
        // Normal chats chained after another non-event chat use `FinishChat = 10` so neither needs a fake event button.
        let (trigger, who, sub) = if is_epilogue {
            (EVENT_TRIGGER, "0".to_string(), 0)
        } else if let Some(before) = after_normal {
            (FINISH_CHAT, before.to_string(), 0)
        } else if let Some(points) = chat.points {
            (WITH_POINTS, hero.to_string(), i32::from(points))
        } else {
            (AT_ONCE, "0".to_string(), 0)
        };
        let none = json!({"FriendshipContentsTrigger": 0, "MainValue": "0", "SubValue": 0});
        let first = json!({"FriendshipContentsTrigger": trigger, "MainValue": who, "SubValue": sub});
        let set = object(json!({
            "AppChattingGroupID": id, "ChattingBelongChatRoom": room, "ChatIsKeyword": chat.keyword.is_some(),
            "EventOccurAfterChattingEnd": show_button, "EventAfterChattingEnd": event,
            "appContentsTriggers": [first, none, none],
        }));
        self.add_rows("AppChattingGather", &one("AppChattingGroupID", json!(LIKE_CHAT)), &set)?;
        if let Some(word) = &chat.keyword {
            self.texts.insert(format!("AppChattingGather.ChatKeywordText.{id}"), Text::All(word.clone()));
        }
        let messages = chat.messages()?;
        for (i, message) in messages.iter().enumerate() {
            self.message(id, i + 1, message)?;
        }
        if has_event {
            self.event(chat, next, new_achievements)?;
        } else if is_epilogue {
            let key = format!("AppChattingGather.MessageBoxAfterChattingEnd.{id}");
            match &chat.button {
                Some(label) => {
                    self.texts.insert(key, Text::All(label.clone()));
                }
                None => {
                    self.copies.insert(key, format!("AppChattingGather.MessageBoxAfterChattingEnd.{LIKE_CHAT}"));
                }
            }
        }
        // Event-rewarded chats (`after: <event_chat>`) and in-event epilogues are delivered by their event,
        // whereas independent chats and `FinishChat`-gated chats belong in `heroDefaultChatIDList`.
        if !is_epilogue && (chat.after.is_none() || after_normal.is_some()) {
            self.offer(hero, "heroDefaultChatIDList", id)?;
        }
        self.tell_server("chat", json!({"chats": {id.to_string(): {"heroes": [chat.hero], "event": event, "answers": default_answers(&messages)}}}));
        Ok(())
    }

    /// The game looks in these lists for the chats and posts that a hero can start.
    pub(super) fn offer(&mut self, hero: i32, list: &str, id: i32) -> Result<()> {
        let table = self.table("Friendship")?;
        let rows = table.matching(&one("FriendshipHeroCharacterID", json!(hero)))?;
        let row = *rows.first().with_context(|| format!("编号 {hero} 的护卫没有聊天功能"))?;
        match table.cell(row, list)? {
            Value::Array(all) => {
                all.retain(|c| c.as_i64() != Some(0));
                all.push(id.into());
            }
            none => *none = Value::Array(vec![id.into()]),
        }
        Ok(())
    }

    /// The room in which only this hero and the player are.
    fn room(&mut self, hero: i32) -> Result<i64> {
        let wanted = object(json!({"appChattingRoomHeroIdList": [hero], "AppChattingRoomIsGroupchat": false}));
        let table = self.table("AppChattingRoom")?;
        if let Some(row) = table.matching(&wanted)?.first() {
            return table.cell(*row, "AppChattingRoomID")?.as_i64().context("an unknown row");
        }
        let name = self.heroes.get(&hero).with_context(|| format!("没有编号 {hero} 的护卫，或者它没有聊天室"))?.clone();
        let table = self.table("AppChattingRoom")?;
        let is_like = object(json!({"AppChattingRoomIsGroupchat": false, "AppChattingRoomID": 1}));
        let set = object(json!({"AppChattingRoomID": hero, "appChattingRoomHeroIdList": [hero]}));
        ensure!(!table.matching(&is_like)?.is_empty(), "找不到可以当模板的聊天室");
        self.add_rows("AppChattingRoom", &is_like, &set)?;
        self.texts.insert(format!("AppChattingRoom.AppChattingRoomName.{hero}"), name);
        Ok(hero.into())
    }

    fn message(&mut self, chat: i32, number: usize, message: &Message) -> Result<()> {
        let answers = if message.answers.is_empty() { vec![0] } else { message.answers.clone() };
        let set = object(json!({
            "AppChattingGroupID": chat, "AppChattingNumber": number,
            "ChatIsLastChatBeforeEnterTheRoom": number == 1, "ChatIsSystemMessage": message.is_note,
            "ChatTalkerID": message.by, "ChatIsShowNameAndIcon": message.shows_name,
            "ChatAttachedImageFileName": message.picture, "ChattingGroupIsEnd": message.next == 0,
            "NextChattingNumber": message.next, "chattingAnswer": answers,
        }));
        let like = object(json!({"AppChattingGroupID": LIKE_CHAT, "AppChattingNumber": 1}));
        self.add_rows("AppChatting", &like, &set)?;
        let texts = [("ChatTalkText", !message.text.is_empty()), ("ChatAnswerButtonText", message.is_answer)];
        for (key, _) in texts.into_iter().filter(|t| t.1) {
            self.texts.insert(format!("AppChatting.{key}.{chat}.{number}"), Text::All(message.text.clone()));
        }
        Ok(())
    }

    /// The end of a chat pays, raises the friendship and brings the chats that follow.
    fn event(
        &mut self,
        chat: &Chat,
        next: &[i32],
        new_achievements: &mut BTreeMap<i32, (i32, BTreeMap<u8, i32>)>,
    ) -> Result<()> {
        let (id, hero) = (chat.id, chat.friend());
        if let Some(level) = chat.level {
            let has_level = json!({"FriendshipLevelHeroCharacterID": hero, "HeroFriendshipLevel": level});
            let is_known = !self.table("FriendshipLevel")?.matching(&object(has_level))?.is_empty();
            ensure!(is_known && level > 0, "编号 {hero} 的护卫没有好感度等级 {level}");
            self.register_friendship_archive(chat, hero, level, new_achievements)?;
        }
        // The game writes 0 where an event only pays. With a level it always shows that the friendship rises.
        let level = chat.level.unwrap_or(0);
        let mut set = object(json!({
            "FriendshipEventID": id, "FriendshipEventFlowStartContentID": id, "FriendshipEventRewardGroupID": REWARDS + id,
        }));
        if chat.story.is_some() || chat.epilogue.is_some() {
            set.insert("friendshipEventFlows".into(), super::story::flows(chat.story, chat.epilogue));
        }
        self.add_rows("FriendshipEvent", &one("FriendshipEventID", json!(LIKE_EVENT)), &set)?;
        let chats = if next.is_empty() { &[0][..] } else { next };
        let set = object(json!({
            "StageEventRewardID": REWARDS + id, "StageEventRewardGold": chat.gold,
            "StageFriendshipRewardHeroID": hero, "StageFriendshipRewardLevel": level,
            "stageEventRewardChatIDList": chats, "stageEventRewardBoardIDList": [0],
            // Columns without a name: a hero and the traits it gets.
            "15": 0, "16": [0],
        }));
        self.add_rows("StageEventReward", &one("StageEventRewardID", json!(LIKE_REWARD)), &set)?;
        self.texts.insert(format!("FriendshipEvent.FriendshipEventResultText.{id}"), Text::All(chat.summary()?));
        let button_key = format!("AppChattingGather.MessageBoxAfterChattingEnd.{id}");
        if let Some(label) = &chat.button {
            self.texts.insert(button_key, Text::All(label.clone()));
        } else if chat.story.is_some() {
            self.texts.insert(button_key, Text::All(DEFAULT_STORY_BUTTON.into()));
        } else {
            self.copies.insert(button_key, format!("AppChattingGather.MessageBoxAfterChattingEnd.{LIKE_CHAT}"));
        }
        self.tell_server("chat", json!({"events": {id.to_string(): REWARDS + id}}));
        let mut reward = self.game.source("stage")?["rewards"][LIKE_REWARD.to_string()].clone();
        reward["gold"] = json!(chat.gold);
        reward["chats"] = json!(next);
        reward["boards"] = json!([]);
        reward["friend"] = json!([hero, level]);
        self.tell_server("stage", json!({"rewards": {(REWARDS + id).to_string(): reward}}));
        Ok(())
    }

    /// Registers a friendship level-up event in `FriendshipLevel.friendshipLevelUpEventIDList`,
    /// `ReplayLove`, and `Achievement` (`AchievementLogType = 20`) so `图鉴 -> 重温好感度`
    /// (`Panel_Archive_Story_Friendship.SetFriendshipData`) resolves both the header title and replay cards.
    fn register_friendship_archive(
        &mut self,
        chat: &Chat,
        hero: i32,
        level: u8,
        new_achievements: &mut BTreeMap<i32, (i32, BTreeMap<u8, i32>)>,
    ) -> Result<()> {
        // 1. Link the level-up event on the preceding FriendshipLevel row (`level - 1`, matching vanilla).
        let prev_level = i32::from(level) - 1;
        let wanted = object(json!({"FriendshipLevelHeroCharacterID": hero, "HeroFriendshipLevel": prev_level}));
        let table = self.table("FriendshipLevel")?;
        if let Some(&row) = table.matching(&wanted)?.first() {
            match table.cell(row, "friendshipLevelUpEventIDList")? {
                Value::Array(list) => {
                    list.retain(|v| v.as_i64() != Some(0));
                    if !list.iter().any(|v| v.as_i64() == Some(i64::from(chat.id))) {
                        list.push(chat.id.into());
                    }
                }
                cell => *cell = Value::Array(vec![chat.id.into()]),
            }
        }

        // 2. Add `ReplayLove` row `(HeroID, FriendShipID)` if not already present.
        let mut entries: Vec<(i32, i32, String)> = Vec::new();
        let default_chat_title = chat.button.clone().unwrap_or_else(|| format!("好感度 Lv.{level} 轻语聊"));
        entries.push((REPLAY_CHAT, chat.id, default_chat_title));
        if let Some(story) = chat.story {
            entries.push((REPLAY_DIALOGUE, super::story::group(story), format!("好感度 Lv.{level} 剧情")));
        }
        if let Some(epilogue) = chat.epilogue {
            entries.push((REPLAY_CHAT, epilogue, format!("好感度 Lv.{level} 后话")));
        }
        let title_slot = if chat.story.is_some() { 1 } else { 0 };
        let title_key = format!("ReplayLove.ReplayEvent.EventUIName.{hero}.{level}.{title_slot}");

        let exists = !self
            .table("ReplayLove")?
            .matching(&object(json!({"HeroID": hero, "FriendShipID": level})))?
            .is_empty();
        if !exists {
            let mut slots = Vec::with_capacity(REPLAY_SLOTS);
            for slot in 0..REPLAY_SLOTS {
                let ui_key = format!("ReplayLove.ReplayEvent.EventUIName.{hero}.{level}.{slot}");
                let (kind, content_id) = match entries.get(slot) {
                    Some((kind, content_id, default_text)) => {
                        self.texts.entry(ui_key.clone()).or_insert_with(|| Text::All(default_text.clone()));
                        (*kind, *content_id)
                    }
                    None => (REPLAY_NONE, 0),
                };
                slots.push(json!({
                    "ReplayEventType": kind,
                    "eventUIName": ui_key,
                    "ContentID": content_id,
                    "StageEventID": 0,
                    "ReplayUIImageFileName": Json::Null,
                }));
            }
            let like = object(json!({"HeroID": LIKE_REPLAY_HERO, "FriendShipID": LIKE_REPLAY_LEVEL}));
            let set = object(json!({"HeroID": hero, "FriendShipID": level, "replayEvent": slots}));
            self.add_rows("ReplayLove", &like, &set)?;
        }

        // 3. Add `Achievement` row (`AchievementLogType = 20, AchievementLogValue = hero, AchievementGoalValue = level`)
        //    so `Panel_Archive_Story_Friendship.GetFriendshipAchievement` returns non-null and enables arrow buttons.
        let ach_exists = !self
            .table("Achievement")?
            .matching(&object(json!({
                "AchievementLogType": ACHIEVEMENT_LOG_FRIENDSHIP,
                "AchievementLogValue": hero,
                "AchievementGoalValue": level,
            })))?
            .is_empty();
        if !ach_exists {
            let (ach_id, ach_group, gems) = {
                let table = self.table("Achievement")?;
                let existing = table.matching(&object(json!({
                    "AchievementLogType": ACHIEVEMENT_LOG_FRIENDSHIP,
                    "AchievementLogValue": hero,
                })))?;
                let (ach_id, ach_group) = if let Some(&row) = existing.first() {
                    let id = table.cell(row, "AchievementID")?.as_i64().context("an unknown row")? as i32;
                    let group = table.cell(row, "AchievementGroup")?.as_i64().context("an unknown row")? as i32;
                    (id, group)
                } else {
                    let mut max_id = 0i32;
                    let mut max_group = 0i32;
                    for r in 0..table.rows.len() {
                        max_id = max_id.max(table.cell(r, "AchievementID")?.as_i64().unwrap_or(0) as i32);
                        max_group = max_group.max(table.cell(r, "AchievementGroup")?.as_i64().unwrap_or(0) as i32);
                    }
                    (max_id + 1, max_group + 1)
                };
                let like = object(json!({"AchievementID": LIKE_FRIENDSHIP_ACHIEVEMENT, "AchievementStep": level}));
                let tmpl_row = *table
                    .matching(&like)?
                    .first()
                    .with_context(|| format!("找不到好感度成就模板 Lv.{level}"))?;
                let gems = table.cell(tmpl_row, "AchievementGemValue")?.as_i64().unwrap_or(1) as i32;
                (ach_id, ach_group, gems)
            };
            let like = object(json!({"AchievementID": LIKE_FRIENDSHIP_ACHIEVEMENT, "AchievementStep": level}));
            let set = object(json!({
                "AchievementID": ach_id,
                "AchievementStep": level,
                "AchievementGroup": ach_group,
                "AchievementGroupStep": level,
                "AchievementLogType": ACHIEVEMENT_LOG_FRIENDSHIP,
                "AchievementLogValue": hero,
                "AchievementGoalValue": level,
            }));
            self.add_rows("Achievement", &like, &set)?;
            let hero_name = self
                .heroes
                .get(&hero)
                .map(|t| t.of(crate::table::LANGUAGES[0]).to_string())
                .unwrap_or_else(|| format!("护卫{hero}"));
            self.texts
                .entry(format!("Achievement.AchievementName.{ach_id}.{level}"))
                .or_insert_with(|| Text::All(format!("达成{hero_name}好感度{level}等级")));
            // Chain AchievementUIName to the episode's ReplayLove title so mod `texts` overrides drive both.
            self.copies.insert(format!("Achievement.AchievementUIName.{ach_id}.{level}"), title_key);
            new_achievements.entry(hero).or_insert_with(|| (ach_id, BTreeMap::new())).1.insert(level, gems);
        }
        Ok(())
    }
}
