//! Stories of the friendship as text files. A chat starts one with its number.
//!
//! ```text
//! hero: 9001
//! background: Dialogue_BG_ScreenShot_Lobby_Main_001
//! music: BGM_Dayoff
//!
//! * What nobody says.
//! {Smile_001 Greeting_HatTipping_001} What the hero says, with a face and a gesture.
//! > One answer
//!   Only after this answer.
//! > Another answer
//! After both.
//! [place: 17 left]
//! @17 What another hero says.
//! @Somebody What somebody says who is not seen.
//! [background: Another]
//! [fade: white 0.5]
//! [place: 17 left from-left]
//! [leave: 17 to-left]
//! [shake: 3]
//! [sound: DL_DoorKnock]
//! ```

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};

/// The numbers of the lines have three digits.
const MAX_LINES: usize = 300;
/// The game has places for five.
const MAX_ANSWERS: usize = 5;
/// From left to right, as the game counts them.
const PLACES: [&str; 9] = ["left4", "left3", "left2", "left", "center", "right", "right2", "right3", "right4"];
const CENTER: usize = 4;
/// Seconds of a change of the picture, and how much it shakes. Most stories of the game have these.
const FADE_TIME: f32 = 1.0;
const SHAKE: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    Black,
    White,
    Red,
}

/// How a hero comes or goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    Left,
    Right,
    Fade,
}

/// What happens once, at the beginning or the end of a line.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Cues {
    pub opens: Option<(Color, f32)>,
    pub closes: Option<(Color, f32)>,
    pub comes: BTreeMap<i32, Way>,
    pub goes: BTreeMap<i32, Way>,
    pub shake: Option<f32>,
    pub sound: Option<String>,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Story {
    pub id: i32,
    pub hero: i32,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Voice {
    Nobody,
    Hero(i32),
    /// Only a name.
    Unseen(String),
}

/// What is seen during a line.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Stage {
    pub background: String,
    /// Where each hero stands.
    pub places: BTreeMap<i32, usize>,
    /// The faces and gestures each hero had, the last ones first. A face stays until there is another.
    pub acts: BTreeMap<i32, Vec<String>>,
}

/// A line as the game has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub voice: Voice,
    pub text: String,
    pub stage: Stage,
    /// The names of faces and gestures that begin with this line.
    pub acts: Vec<String>,
    /// Starts with this line; empty stops what plays.
    pub music: Option<String>,
    pub cues: Cues,
    /// Counted from 1; 0 = the end.
    pub next: usize,
    pub answers: Vec<(String, usize)>,
}

/// Something that goes on with the next line: a line, or one of its answers.
type End = (usize, Option<usize>);

struct Reader<'a> {
    rows: &'a [(usize, &'a str)],
    hero: i32,
    done: Vec<Line>,
    music: Option<String>,
    /// For the next line.
    cues: Cues,
}

impl Story {
    pub fn read(id: i32, text: &str) -> Result<Self> {
        let text = text.trim_start_matches('\u{feff}');
        let mut lines = text.lines().enumerate().map(|(i, line)| (i + 1, line.trim_end())).peekable();
        while lines.next_if(|(_, line)| line.is_empty()).is_some() {}
        let (mut hero, mut stage, mut music) = (0, Stage::default(), None);
        while let Some((at, line)) = lines.next_if(|(_, line)| !line.is_empty()) {
            let (name, value) =
                line.split_once([':', '：']).with_context(|| format!("第 {at} 行应该是「名称: 内容」"))?;
            let value = value.trim();
            match name.trim() {
                "hero" => hero = number(value, at)?,
                "background" => stage.background = value.to_string(),
                "music" => music = Some(value.to_string()),
                name => bail!("第 {at} 行的「{name}」不认识"),
            }
        }
        ensure!(hero > 0, "开头要写 hero: 护卫的编号");
        ensure!(!stage.background.is_empty(), "开头要写 background: 背景图的名字");
        stage.places.insert(hero, CENTER);
        let rows: Vec<(usize, &str)> = lines.filter(|(_, line)| !line.trim().is_empty()).collect();
        let mut reader = Reader { rows: &rows, hero, done: Vec::new(), music, cues: Cues::default() };
        let ends = reader.block(0..rows.len(), &mut stage, Vec::new())?;
        let lines = reader.done;
        ensure!(!lines.is_empty(), "空行后面要写剧情内容");
        ensure!(ends.iter().all(|end| end.1.is_none()), "剧情不能停在选项上，最后要再有一句话");
        ensure!(lines.len() <= MAX_LINES, "太长了，最多 {MAX_LINES} 句");
        Ok(Self { id, hero, lines })
    }
}

impl Reader<'_> {
    /// Reads the rows that are equally far from the left. The first line follows the open ends; returns the new ones.
    fn block(&mut self, range: std::ops::Range<usize>, stage: &mut Stage, mut ends: Vec<End>) -> Result<Vec<End>> {
        let rows = self.rows;
        let Some(left) = rows[range.clone()].first().map(|(_, row)| indent(row)) else { return Ok(ends) };
        let mut at = range.start;
        while at < range.end {
            let (number, row) = rows[at];
            ensure!(indent(row) == left, "第 {number} 行前面的空格数不对");
            let row = row.trim_start();
            at += 1;
            if let Some(answer) = row.strip_prefix(['>', '＞']) {
                ensure!(!ends.is_empty(), "第 {number} 行：剧情不能从选项开始");
                ensure!(ends.iter().all(|end| end.1.is_none()), "第 {number} 行：选项后面要先有一句话，才能再有选项");
                let mut answer = Some((number, answer));
                let mut after = Vec::new();
                let mut count = 0;
                while let Some((number, text)) = answer.take() {
                    count += 1;
                    ensure!(count <= MAX_ANSWERS, "第 {number} 行：一次最多 {MAX_ANSWERS} 个选项");
                    let mut here = Vec::new();
                    for (line, _) in &ends {
                        let answers = &mut self.done[*line].answers;
                        answers.push((said(text, number)?, 0));
                        here.push((*line, Some(answers.len() - 1)));
                    }
                    let end = rows[at..range.end].iter().position(|(_, row)| indent(row) <= left);
                    let end = end.map_or(range.end, |n| at + n);
                    // What an answer changes on the stage is only there until its end.
                    after.extend(self.block(at..end, &mut stage.clone(), here)?);
                    at = end;
                    if let Some((number, row)) = rows[at..range.end].first().filter(|(_, row)| indent(row) == left) {
                        answer = row.trim_start().strip_prefix(['>', '＞']).map(|text| (*number, text));
                        at += usize::from(answer.is_some());
                    }
                }
                ends = after;
            } else if let Some(order) = row.strip_prefix('[').and_then(|row| row.strip_suffix(']')) {
                self.order(order, number, stage, &ends)?;
            } else {
                let line = self.line(row, number, stage)?;
                self.done.push(line);
                let place = self.done.len();
                for (line, answer) in ends {
                    match answer {
                        Some(answer) => self.done[line].answers[answer].1 = place,
                        None => self.done[line].next = place,
                    }
                }
                ends = vec![(place - 1, None)];
            }
        }
        Ok(ends)
    }

    /// A change of the stage.
    fn order(&mut self, order: &str, at: usize, stage: &mut Stage, ends: &[End]) -> Result<()> {
        let (name, value) = order.split_once([':', '：']).unwrap_or((order, ""));
        let value = value.trim();
        match name.trim() {
            "background" => stage.background = said(value, at)?,
            "music" => self.music = Some(value.to_string()),
            "place" => {
                let mut words = value.split_whitespace();
                let hero = words.next().unwrap_or_default();
                let place = words.next().unwrap_or(PLACES[CENTER]);
                let way = words.next().map(|word| way(word, "from-", at)).transpose()?;
                ensure!(words.next().is_none(), "第 {at} 行写得太多了");
                let place = PLACES.iter().position(|p| *p == place);
                let place = place.with_context(|| format!("第 {at} 行的位置只能是 {}", PLACES.join("、")))?;
                let hero = number(hero, at)?;
                let is_free = stage.places.iter().all(|(other, there)| *other == hero || *there != place);
                ensure!(is_free, "第 {at} 行：那个位置已经有人");
                let was_there = stage.places.insert(hero, place).is_some();
                if let Some(way) = way {
                    ensure!(!was_there, "第 {at} 行：{hero} 已经在场，不能再入场");
                    self.cues.comes.insert(hero, way);
                }
            }
            "leave" => {
                let (hero, word) = value.split_once(' ').map_or((value, None), |(hero, word)| (hero, Some(word)));
                let hero = number(hero, at)?;
                ensure!(stage.places.remove(&hero).is_some(), "第 {at} 行：{hero} 本来就不在场");
                if let Some(word) = word {
                    let way = way(word.trim(), "to-", at)?;
                    // It goes at the end of the line before, and only an answer decides about it here.
                    let is_said = !ends.is_empty() && ends.iter().all(|end| end.1.is_none());
                    ensure!(is_said, "第 {at} 行：前面要先有一句话，才能走出画面");
                    for (line, _) in ends {
                        self.done[*line].cues.goes.insert(hero, way);
                    }
                }
                self.cues.comes.remove(&hero);
                stage.acts.remove(&hero);
            }
            "fade" => {
                let (color, time) = value.split_once(' ').unwrap_or((value, ""));
                let color = match color {
                    "" | "black" => Color::Black,
                    "white" => Color::White,
                    "red" => Color::Red,
                    _ => bail!("第 {at} 行的颜色只能是 black、white、red"),
                };
                let fade = (color, amount(time, FADE_TIME, 0.1..=5.0, at)?);
                self.cues.opens = Some(fade);
                // After an answer the picture is dark at once: the line before it is the same for all answers.
                for (line, _) in ends.iter().filter(|end| end.1.is_none()) {
                    self.done[*line].cues.closes = Some(fade);
                }
            }
            "shake" => self.cues.shake = Some(amount(value, SHAKE, 1.0..=10.0, at)?),
            "sound" => self.cues.sound = Some(said(value, at)?),
            name => bail!("第 {at} 行的「{name}」不认识"),
        }
        Ok(())
    }

    fn line(&mut self, row: &str, at: usize, stage: &mut Stage) -> Result<Line> {
        let (voice, text) = if let Some(text) = row.strip_prefix('*') {
            (Voice::Nobody, text)
        } else if let Some(other) = row.strip_prefix('@') {
            let (who, text) = other.split_once(char::is_whitespace).with_context(|| format!("第 {at} 行没有写内容"))?;
            ensure!(!who.is_empty(), "第 {at} 行的 @ 后面要写护卫的编号，或者一个名字");
            (who.parse().map_or_else(|_| Voice::Unseen(who.to_string()), Voice::Hero), text)
        } else {
            (Voice::Hero(self.hero), row)
        };
        let mut text = text.trim();
        let mut acts = Vec::new();
        if let Some((all, rest)) = text.strip_prefix('{').and_then(|text| text.split_once('}')) {
            ensure!(matches!(voice, Voice::Hero(_)), "第 {at} 行：只有护卫才有表情和动作");
            acts = all.split_whitespace().map(str::to_string).collect();
            text = rest;
        }
        if let Voice::Hero(hero) = voice {
            ensure!(hero > 1, "第 {at} 行：主角说话请写成选项，或者用旁白");
            ensure!(acts.is_empty() || stage.places.contains_key(&hero), "第 {at} 行：{hero} 不在场，不能有表情和动作");
        }
        let text = said(text, at)?;
        if let Voice::Hero(hero) = voice {
            stage.acts.entry(hero).or_default().splice(0..0, acts.iter().cloned());
        }
        let (music, cues) = (self.music.take(), std::mem::take(&mut self.cues));
        Ok(Line { voice, text, stage: stage.clone(), acts, music, cues, next: 0, answers: Vec::new() })
    }
}

fn indent(row: &str) -> usize {
    row.chars().take_while(|c| c.is_whitespace()).count()
}

fn way(word: &str, start: &str, at: usize) -> Result<Way> {
    Ok(match word.strip_prefix(start).unwrap_or(word) {
        "left" if word != "left" => Way::Left,
        "right" if word != "right" => Way::Right,
        "fade" => Way::Fade,
        _ => bail!("第 {at} 行的「{word}」只能是 {start}left、{start}right、fade"),
    })
}

fn amount(text: &str, usual: f32, range: std::ops::RangeInclusive<f32>, at: usize) -> Result<f32> {
    if text.trim().is_empty() {
        return Ok(usual);
    }
    let number = text.trim().parse().ok().filter(|n| range.contains(n));
    number.with_context(|| format!("第 {at} 行的「{}」要是 {} 到 {} 的数字", text.trim(), range.start(), range.end()))
}

fn said(text: &str, at: usize) -> Result<String> {
    let text = text.trim();
    ensure!(!text.is_empty(), "第 {at} 行没有写内容");
    Ok(text.to_string())
}

fn number(text: &str, at: usize) -> Result<i32> {
    text.trim().parse().ok().filter(|n| *n > 0).with_context(|| format!("第 {at} 行的「{text}」不是可用的编号"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "hero: 9001\nbackground: Room\nmusic: Song\n\n";

    fn read(text: &str) -> Result<Story> {
        Story::read(20_000, &format!("{START}{text}"))
    }

    #[test]
    fn lines_have_voices_and_a_stage() {
        let story = read("* Rain.\n{Smile Wave} Hello.\n[place: 17 left]\n[music:]\n@17 Hi.\n@A guard Halt.\n[leave: 9001]\n[background: Street]\n* Later.").unwrap();
        let lines = &story.lines;
        assert_eq!(lines.iter().map(|l| l.next).collect::<Vec<_>>(), [2, 3, 4, 5, 0]);
        assert_eq!((&lines[0].voice, lines[0].music.as_deref()), (&Voice::Nobody, Some("Song")));
        assert_eq!((&lines[1].voice, &lines[1].text[..], &lines[1].music), (&Voice::Hero(9001), "Hello.", &None));
        assert_eq!(lines[1].acts, ["Smile", "Wave"]);
        assert_eq!((&lines[3].stage.acts[&9001][..], lines[3].acts.len()), (&lines[1].acts[..], 0));
        assert!(!lines[4].stage.acts.contains_key(&9001));
        assert_eq!((&lines[2].voice, lines[2].music.as_deref()), (&Voice::Hero(17), Some("")));
        assert_eq!(lines[2].stage.places, [(17, 3), (9001, CENTER)].into());
        assert_eq!((&lines[3].voice, &lines[3].text[..]), (&Voice::Unseen("A".into()), "guard Halt."));
        assert_eq!((&lines[4].stage.background[..], lines[4].stage.places.len()), ("Street", 1));
    }

    #[test]
    fn cues_belong_to_the_lines_around_them() {
        let story = read("[fade: white 0.5]\nA.\n[leave: 9001 to-left]\n[fade]\nB.\n[place: 17 left from-right]\n[shake]\n[sound: Knock]\n@17 C.\n[fade: red]").unwrap();
        let cues: Vec<_> = story.lines.iter().map(|line| &line.cues).collect();
        assert_eq!((cues[0].opens, cues[0].closes), (Some((Color::White, 0.5)), Some((Color::Black, 1.0))));
        assert_eq!((&cues[0].goes, cues[1].opens), (&[(9001, Way::Left)].into(), Some((Color::Black, 1.0))));
        assert_eq!((&cues[2].comes, cues[2].shake), (&[(17, Way::Right)].into(), Some(5.0)));
        assert_eq!((cues[2].sound.as_deref(), cues[2].closes), (Some("Knock"), Some((Color::Red, 1.0))));
        assert_eq!(cues[1].closes, None);
    }

    #[test]
    fn answers_lead_to_their_lines_and_meet_again() {
        let story =
            read("Well?\n> Yes\n  [background: Garden]\n  Good.\n  Really.\n> No\n> Maybe\n  Hm.\nSo be it.").unwrap();
        let lines = &story.lines;
        let to: Vec<_> = lines[0].answers.iter().map(|(text, to)| (&text[..], *to)).collect();
        assert_eq!(to, [("Yes", 2), ("No", 5), ("Maybe", 4)]);
        assert_eq!(lines.iter().map(|l| l.next).collect::<Vec<_>>(), [0, 3, 5, 5, 0]);
        assert_eq!(lines[2].stage.background, "Garden");
        assert_eq!((&lines[3].stage.background[..], &lines[4].stage.background[..]), ("Room", "Room"));
    }

    #[test]
    fn answers_can_be_inside_of_answers() {
        let story = read("One?\n> A\n  Two?\n  > B\n    Three.\n  > C\n> D\nEnd.").unwrap();
        assert_eq!(story.lines[0].answers, [("A".into(), 2), ("D".into(), 4)]);
        assert_eq!(story.lines[1].answers, [("B".into(), 3), ("C".into(), 4)]);
        assert_eq!(story.lines[2].next, 4);
    }

    #[test]
    fn mistakes_name_their_line() {
        for (text, why) in [
            ("> Yes\nNo", "第 5 行"),
            ("Well?\n> Yes", "停在选项"),
            ("Well?\n> Yes\n> No\n> A\n> B\n> C\n> D\nEnd", "最多 5 个"),
            ("Well?\n> Yes\n[background: B]\n> No\nEnd", "第 8 行"),
            ("Hello\n   there", "第 6 行"),
            ("@1 Hello", "主角"),
            ("@17 {Smile} Hello", "不在场"),
            ("* {Smile} Hello", "表情"),
            ("[place: 17]\nHello", "已经有人"),
            ("[place: 17 up]\nHello", "位置"),
            ("[leave: 17]\nHello", "不在场"),
            ("[jump: 17]\nHello", "jump"),
            ("[fade: pink]\nHello", "颜色"),
            ("[fade: black 99]\nHello", "0.1 到 5"),
            ("[place: 17 left up]\nHello", "from-left"),
            ("[place: 9001 left fade]\nHello", "已经在场"),
            ("[leave: 9001 to-left]\n* Hello", "先有一句话"),
            ("Well?\n> A\n  [leave: 9001 fade]\n  * Hm\nEnd", "先有一句话"),
            ("[background: B]", "剧情内容"),
            ("{Smile}", "没有写内容"),
            ("", "剧情内容"),
        ] {
            let error = format!("{:#}", read(text).unwrap_err());
            assert!(error.contains(why), "{text}: {error}");
        }
        assert!(Story::read(20_000, "hero: 9001\n\nHello").is_err());
        assert!(Story::read(20_000, "background: Room\n\nHello").is_err());
    }
}
