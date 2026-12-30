//! Chats as text files:
//!
//! ```text
//! hero: 9001
//! points: 200
//!
//! What the hero says.
//! > One answer
//!   Only after this answer.
//! > Another answer
//! After both.
//! @17 What another hero says.
//! * What the chat itself says.
//! [NameOfAPicture]
//! ```

use std::collections::BTreeSet;

use anyhow::{bail, ensure, Context, Result};

/// The game sends the chosen answers as numbers of 8 bits, and never has more than three to choose from.
const MAX_LINES: usize = 120;
const MAX_ANSWERS: usize = 3;
pub const PROTAGONIST: i32 = 1;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Chat {
    pub id: i32,
    /// In whose chat room it is.
    pub hero: i32,
    /// Whose friendship it belongs to, if that is somebody else: in the game others introduce a new hero.
    pub about: Option<i32>,
    /// It appears when the friendship has so many points.
    pub points: Option<u16>,
    /// It appears after this one.
    pub after: Option<i32>,
    /// The player starts it by choosing this word.
    pub keyword: Option<String>,
    /// The level the friendship reaches at the end, and money.
    pub level: Option<u8>,
    pub gold: u32,
    /// The story that follows it, before the reward.
    pub story: Option<i32>,
    /// In-event post-story chat (`FriendshipEventFlowType.Chat = 1`) opened inside Palrang Talk right after the story.
    pub epilogue: Option<i32>,
    /// Text on the pink action button at the end of an event chat (`MessageBoxAfterChattingEnd`).
    pub button: Option<String>,
    /// What the game tells about it together with the reward.
    pub summary: Option<String>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// The number of a hero; the protagonist is one too.
    Say(i32, String),
    Picture(i32, String),
    Note(String),
    Choose(Vec<(String, Vec<Line>)>),
}

/// A message as the game has it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Message {
    pub by: i32,
    pub text: String,
    pub picture: Option<String>,
    pub is_note: bool,
    pub is_answer: bool,
    /// The first message of somebody shows who it is.
    pub shows_name: bool,
    /// Counted from 1; 0 = the end.
    pub next: usize,
    pub answers: Vec<usize>,
}

/// The names of all pictures that are sent.
pub fn pictures(chats: &[Chat]) -> Result<BTreeSet<String>> {
    let mut all = BTreeSet::new();
    for chat in chats {
        all.extend(chat.messages()?.into_iter().filter_map(|m| m.picture));
    }
    Ok(all)
}

impl Chat {
    pub fn read(id: i32, text: &str) -> Result<Self> {
        let text = text.trim_start_matches('\u{feff}');
        let mut chat = Self { id, ..Default::default() };
        let mut lines = text.lines().enumerate().map(|(i, line)| (i + 1, line.trim_end())).peekable();
        while lines.next_if(|(_, line)| line.is_empty()).is_some() {}
        while let Some((at, line)) = lines.next_if(|(_, line)| !line.is_empty()) {
            let (name, value) =
                line.split_once([':', '：']).with_context(|| format!("第 {at} 行应该是「名称: 内容」"))?;
            let (name, value) = (name.trim(), value.trim());
            let wrong = || format!("第 {at} 行的「{value}」不是可用的数字");
            match name {
                "hero" => chat.hero = value.parse().ok().with_context(wrong)?,
                "about" => chat.about = Some(value.parse().ok().filter(|h| *h > PROTAGONIST).with_context(wrong)?),
                "points" => chat.points = Some(value.parse().ok().with_context(wrong)?),
                "after" => chat.after = Some(value.parse().ok().with_context(wrong)?),
                "level" => chat.level = Some(value.parse().ok().with_context(wrong)?),
                "gold" => chat.gold = value.parse().ok().filter(|g| *g <= 100_000_000).with_context(wrong)?,
                "story" => chat.story = Some(value.parse().ok().with_context(wrong)?),
                "epilogue" => chat.epilogue = Some(value.parse().ok().with_context(wrong)?),
                "button" => chat.button = Some(value.to_string()).filter(|v| !v.is_empty()),
                "summary" => chat.summary = Some(value.to_string()).filter(|v| !v.is_empty()),
                "keyword" => chat.keyword = Some(value.to_string()).filter(|v| !v.is_empty()),
                _ => bail!("第 {at} 行的「{name}」不认识"),
            }
        }
        ensure!(chat.hero > PROTAGONIST, "开头要写 hero: 护卫的编号");
        ensure!(!(chat.points.is_some() && chat.after.is_some()), "points 和 after 只能写一个");
        let rest: Vec<(usize, &str)> = lines.filter(|(_, line)| !line.trim().is_empty()).collect();
        chat.lines = block(&rest, chat.hero)?;
        ensure!(!chat.lines.is_empty(), "空行后面要写聊天内容");
        chat.messages()?;
        Ok(chat)
    }

    /// The hero who has to be there for it, and whose friendship rises.
    pub fn friend(&self) -> i32 {
        self.about.unwrap_or(self.hero)
    }

    /// Without one of its own it is the last thing said, because the game leaves an empty space otherwise.
    pub fn summary(&self) -> Result<String> {
        let last =
            || Ok(self.messages()?.into_iter().rfind(|m| !m.text.is_empty()).map_or_else(String::new, |m| m.text));
        self.summary.clone().map_or_else(last, Ok)
    }

    /// All messages in the order of their numbers.
    pub fn messages(&self) -> Result<Vec<Message>> {
        let mut all = Vec::new();
        // The player sends the word, and that is the first message.
        let word = self.keyword.iter().map(|word| Line::Say(PROTAGONIST, word.clone())).collect::<Vec<_>>();
        let ends = put(&word, Vec::new(), &mut all)?;
        put(&self.lines, ends, &mut all)?;
        ensure!(all.len() <= MAX_LINES, "太长了，最多 {MAX_LINES} 句");
        for i in 0..all.len() {
            all[i].shows_name = i == 0 || all[i - 1].by != all[i].by || all[i].is_answer || all[i].is_note;
        }
        Ok(all)
    }
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// Lines that are equally far from the left.
fn block(lines: &[(usize, &str)], hero: i32) -> Result<Vec<Line>> {
    let Some(left) = lines.first().map(|(_, line)| indent(line)) else { return Ok(Vec::new()) };
    let (mut done, mut at) = (Vec::new(), 0);
    let mut is_open = false;
    while let Some((number, line)) = lines.get(at) {
        ensure!(indent(line) == left, "第 {number} 行前面的空格数不对");
        let line = line.trim_start();
        at += 1;
        if let Some(answer) = line.strip_prefix(['>', '＞']) {
            let end = lines[at..].iter().position(|(_, l)| indent(l) <= left).map_or(lines.len(), |n| at + n);
            let answer = (said(answer, *number)?, block(&lines[at..end], hero)?);
            at = end;
            match done.last_mut() {
                Some(Line::Choose(all)) if is_open => all.push(answer),
                _ => done.push(Line::Choose(vec![answer])),
            }
            is_open = true;
            continue;
        }
        is_open = false;
        done.push(if let Some(note) = line.strip_prefix('*') {
            Line::Note(said(note, *number)?)
        } else if let Some(picture) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            Line::Picture(hero, said(picture, *number)?)
        } else if let Some(other) = line.strip_prefix('@') {
            let (who, text) =
                other.split_once(char::is_whitespace).with_context(|| format!("第 {number} 行没有写内容"))?;
            let who = who
                .parse()
                .ok()
                .filter(|w| *w > 0)
                .with_context(|| format!("第 {number} 行的 @ 后面要写护卫的编号"))?;
            match text.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                Some(picture) => Line::Picture(who, said(picture, *number)?),
                None => Line::Say(who, said(text, *number)?),
            }
        } else {
            Line::Say(hero, line.to_string())
        });
    }
    Ok(done)
}

fn said(text: &str, line: usize) -> Result<String> {
    let text = text.trim();
    ensure!(!text.is_empty(), "第 {line} 行没有写内容");
    Ok(text.to_string())
}

/// Appends messages that follow the open ends, and returns the ends that are open then.
fn put(lines: &[Line], mut ends: Vec<usize>, all: &mut Vec<Message>) -> Result<Vec<usize>> {
    for line in lines {
        let mut message = Message::default();
        match line {
            Line::Say(by, text) => (message.by, message.text) = (*by, text.clone()),
            Line::Picture(by, name) => (message.by, message.picture) = (*by, Some(name.clone())),
            Line::Note(text) => {
                // The game wants to know who did what the note says.
                let by = all.last().map_or(PROTAGONIST, |m| m.by);
                (message.by, message.text, message.is_note) = (by, text.clone(), true);
            }
            Line::Choose(answers) => {
                ensure!(answers.len() <= MAX_ANSWERS, "一次最多 {MAX_ANSWERS} 个选项");
                ensure!(!ends.is_empty(), "聊天不能从选项开始，开头请用「@1 内容」");
                ensure!(ends.iter().all(|end| !all[*end].is_answer), "选项后面要先有一句话，才能再有选项");
                let mut after = Vec::new();
                let before = std::mem::take(&mut ends);
                for (text, lines) in answers {
                    let at = all.len();
                    all.push(Message { by: PROTAGONIST, text: text.clone(), is_answer: true, ..Default::default() });
                    for end in &before {
                        all[*end].answers.push(at + 1);
                        if all[*end].next == 0 {
                            all[*end].next = at + 1;
                        }
                    }
                    after.extend(put(lines, vec![at], all)?);
                }
                ends = after;
                continue;
            }
        }
        all.push(message);
        let number = all.len();
        for end in ends.drain(..) {
            all[end].next = number;
        }
        ends.push(number - 1);
    }
    Ok(ends)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "\u{feff}hero: 17\r\npoints：200\r\nlevel: 1\r\n\r\n";

    fn chat(text: &str) -> Result<Chat> {
        Chat::read(20001, &format!("{HEAD}{text}"))
    }

    #[test]
    fn there_is_always_a_summary() {
        let summary = |text| Chat::read(20001, text).unwrap().summary().unwrap();
        assert_eq!(summary("hero: 17\nsummary: We talked: a lot\n\nA\nB"), "We talked: a lot");
        assert_eq!(summary("hero: 17\n\nA\nB\n[P]"), "B");
        assert_eq!(summary("hero: 17\n\n[P]"), "");
    }

    #[test]
    fn event_chat_reads_button_and_epilogue() {
        let chat =
            Chat::read(20001, "hero: 17\nlevel: 1\nstory: 20001\nepilogue: 20002\nbutton: 前往和室\n\nA").unwrap();
        assert_eq!(chat.epilogue, Some(20002));
        assert_eq!(chat.button.as_deref(), Some("前往和室"));
    }

    #[test]
    fn somebody_else_can_introduce_a_hero() {
        let chat = Chat::read(20001, "hero: 7\nabout: 17\nlevel: 1\n\nA").unwrap();
        assert_eq!((chat.messages().unwrap()[0].by, chat.friend()), (7, 17));
        assert_eq!(Chat::read(20001, "hero: 7\n\nA").unwrap().friend(), 7);
        assert!(Chat::read(20001, "hero: 7\nabout: 1\n\nA").is_err());
    }

    #[test]
    fn the_player_begins_with_the_keyword() {
        let chat = Chat::read(20001, "hero: 17\nkeyword: Rain\n\n> Yes\nA").unwrap();
        let all = chat.messages().unwrap();
        let short: Vec<_> = all.iter().map(|m| (m.text.as_str(), m.by, m.next)).collect();
        assert_eq!(short, [("Rain", 1, 2), ("Yes", 1, 3), ("A", 17, 0)]);
    }

    #[test]
    fn keyword_chat_can_wait_for_after_or_points() {
        let after = Chat::read(20002, "hero: 17\nafter: 20001\nkeyword: Rain\n\nA").unwrap();
        assert_eq!((after.after, after.points, after.keyword.as_deref()), (Some(20001), None, Some("Rain")));
        let points = Chat::read(20003, "hero: 17\npoints: 200\nkeyword: Sun\n\nA").unwrap();
        assert_eq!((points.after, points.points, points.keyword.as_deref()), (None, Some(200), Some("Sun")));
    }

    #[test]
    fn answers_split_and_join() {
        let chat = chat("A\nB\n> C\n  D\n  E\n> F\n\nG\n[P]\n* N\n@7 H\n> I").unwrap();
        assert_eq!((chat.hero, chat.points, chat.level), (17, Some(200), Some(1)));
        let all = chat.messages().unwrap();
        let short: Vec<_> = all.iter().map(|m| (m.text.as_str(), m.by, m.next, m.answers.clone())).collect();
        assert_eq!(
            short,
            [
                ("A", 17, 2, vec![]),
                ("B", 17, 3, vec![3, 6]),
                ("C", 1, 4, vec![]),
                ("D", 17, 5, vec![]),
                ("E", 17, 7, vec![]),
                ("F", 1, 7, vec![]),
                ("G", 17, 8, vec![]),
                ("", 17, 9, vec![]),
                ("N", 17, 10, vec![]),
                ("H", 7, 11, vec![11]),
                ("I", 1, 0, vec![]),
            ]
        );
        assert_eq!(all[7].picture.as_deref(), Some("P"));
        let names: Vec<bool> = all.iter().map(|m| m.shows_name).collect();
        assert_eq!(names, [true, false, true, true, false, true, true, false, true, true, true]);
    }

    #[test]
    fn mistakes_are_explained() {
        let why = |text: &str| chat(text).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(why("").contains("空行后面"));
        assert!(why("> A").contains("@1"));
        assert!(why("A\n> B\n  > C").contains("先有一句话"));
        assert!(why("A\n  B").contains("第 6 行"));
        assert!(why("A\n>").contains("第 6 行"));
        assert!(why("A\n> 1\n> 2\n> 3\n> 4").contains("最多 3 个选项"));
        assert!(why(&"A\n".repeat(121)).contains("最多 120 句"));
        assert!(why("@x A").contains("编号"));
        let head = |text: &str| Chat::read(20001, text).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(head("points: 2\n\nA").contains("hero"));
        assert!(head("hero: x\n\nA").contains("数字"));
        assert!(head("hero: 17\npoints: 2\nafter: 20000\n\nA").contains("只能写一个"));
        assert!(head("hero: 17\nnew: 2\n\nA").contains("new"));
        assert!(head("A").contains("名称"));
    }
}
