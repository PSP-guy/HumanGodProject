//! Chats, posts and the friendship events they start. Built by `Code-Generator/build_chat_tables.py`.

use std::collections::HashMap;

use serde::Deserialize;

use crate::table::Table;

#[derive(Deserialize)]
pub struct ChatTables {
    pub points: Points,
    pub chats: HashMap<u16, Chat>,
    pub boards: HashMap<u16, Board>,
    /// The reward of each friendship event, a row of the stage tables.
    pub events: HashMap<i32, i32>,
}

/// Friendship for the first time each of these happens.
#[derive(Deserialize)]
pub struct Points {
    pub like: u16,
    pub chat: u16,
    pub event: u16,
    pub comment: u16,
}

#[derive(Deserialize)]
pub struct Chat {
    /// Everybody in the room.
    pub heroes: Vec<i32>,
    /// 0 = none, also below.
    pub event: i32,
    /// Heroes that the chat waits for.
    #[serde(default)]
    pub needs: Vec<i32>,
    /// The hero whose friendship event has this chat after its story, wherever it takes place.
    #[serde(default)]
    pub story_of: i32,
    /// What the client keeps when the player always takes the first answer.
    #[serde(default)]
    pub answers: Vec<i8>,
}

#[derive(Deserialize)]
pub struct Board {
    /// Who wrote the post.
    pub hero: i32,
    pub event: i32,
    #[serde(default)]
    pub needs: Vec<i32>,
    /// Groups of comments. The client expects one step for each.
    pub groups: usize,
    /// What the player can write: group, step and the hero it pleases.
    replies: Vec<(u8, u8, i32)>,
}

impl Board {
    /// The hero a comment of the player pleases. `None` if the player cannot write it.
    pub fn reply(&self, group: u8, step: u8) -> Option<i32> {
        self.replies.iter().find(|r| (r.0, r.1) == (group, step)).map(|r| r.2)
    }

    /// Takes the steps to where the player has written everything.
    pub fn write_all(&self, steps: &mut [i8]) {
        for &(group, step, _) in &self.replies {
            let Some(last) = usize::from(group).checked_sub(1).and_then(|at| steps.get_mut(at)) else { continue };
            *last = (*last).max(i8::try_from(step).unwrap_or(i8::MAX));
        }
    }
}

pub fn chat_tables() -> &'static ChatTables {
    static TABLES: Table<ChatTables> = Table::new("chat", include_str!("../data/chat_tables.json"));
    TABLES.get()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::growth_tables::growth_tables;
    use crate::stage_tables::stage_tables;

    #[test]
    fn every_reply_has_its_group() {
        for (id, board) in &chat_tables().boards {
            assert!(board.replies.iter().all(|r| (1..=board.groups).contains(&r.0.into())), "post {id}");
        }
    }

    /// Follows the rewards from the first chats on, as if every condition were met.
    #[test]
    fn events_lead_every_friend_to_the_last_level() {
        let tables = chat_tables();
        let mut levels: HashMap<i32, HashSet<u8>> = HashMap::new();
        for reward in tables.events.values() {
            let reward = stage_tables().reward(*reward).expect("every event has a reward");
            assert!(reward.chats.iter().all(|id| tables.chats.contains_key(id)));
            assert!(reward.boards.iter().all(|id| tables.boards.contains_key(id)));
            let (hero, lv) = reward.friend.expect("every event belongs to a hero");
            levels.entry(hero).or_default().insert(lv);
        }
        for (hero, reached) in levels {
            assert!((1..=growth_tables().max_friendship(hero)).all(|lv| reached.contains(&lv)), "hero {hero}");
        }
    }
}
