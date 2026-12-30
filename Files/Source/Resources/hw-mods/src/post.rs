//! Posts in the text form in which mods write them.
//!
//! ```text
//! by: 9001
//! level: 2
//! picture: NameOfAPicture
//! likes: 1200
//!
//! What the post says.
//! #Tag #Tag
//!
//! @17 A comment of hero 17.
//!   > What the player can answer.
//!   @9001 And what comes then.
//! > The player can also start.
//! ```

use anyhow::{bail, ensure, Context, Result};

use crate::chat::PROTAGONIST;

/// The server counts them with 8 bits; the pages of the game have far fewer.
const MAX_COMMENTS: usize = 30;

#[derive(Default, Clone)]
pub struct Post {
    pub id: i32,
    /// The hero who wrote it.
    pub by: i32,
    /// It appears with this level of friendship, or at once.
    pub level: Option<u8>,
    pub picture: String,
    pub likes: i32,
    pub text: String,
    /// Those that answer each other are together.
    pub comments: Vec<Vec<Comment>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub by: i32,
    pub text: String,
}

impl Post {
    pub fn read(id: i32, text: &str) -> Result<Self> {
        let mut post = Self { id, ..Default::default() };
        let lines = text.trim_start_matches('\u{feff}').lines().enumerate().map(|(i, l)| (i + 1, l.trim_end()));
        let mut lines = lines.skip_while(|(_, line)| line.is_empty());
        for (at, line) in lines.by_ref().take_while(|(_, line)| !line.is_empty()) {
            let (name, value) =
                line.split_once([':', '：']).with_context(|| format!("第 {at} 行应该是「名称: 内容」"))?;
            let value = value.trim();
            let wrong = || format!("第 {at} 行的「{value}」不是可用的数字");
            match name.trim() {
                "by" => post.by = value.parse().ok().with_context(wrong)?,
                "level" => post.level = Some(value.parse().ok().filter(|l| *l > 0).with_context(wrong)?),
                "likes" => post.likes = value.parse().ok().filter(|l| *l >= 0).with_context(wrong)?,
                "picture" => post.picture = value.to_string(),
                name => bail!("第 {at} 行的「{name}」不认识"),
            }
        }
        ensure!(post.by > PROTAGONIST, "开头要写 by: 护卫的编号");
        ensure!(!post.picture.is_empty(), "开头要写 picture: 图片名，帖子一定要有图片");
        let mut body = Vec::new();
        for (at, line) in lines.filter(|(_, line)| !line.is_empty()) {
            let start = line.trim_start();
            let comment = if let Some(text) = start.strip_prefix(['>', '＞']) {
                Comment { by: PROTAGONIST, text: text.trim().to_string() }
            } else if let Some(rest) = start.strip_prefix('@') {
                let (who, text) =
                    rest.split_once(char::is_whitespace).with_context(|| format!("第 {at} 行没有写内容"))?;
                let who = who.parse().ok().filter(|w| *w > PROTAGONIST);
                let by = who.with_context(|| format!("第 {at} 行的 @ 后面要写护卫的编号"))?;
                Comment { by, text: text.trim().to_string() }
            } else {
                ensure!(post.comments.is_empty(), "第 {at} 行：评论要用「@编号 内容」或「> 内容」开头");
                body.push(line);
                continue;
            };
            ensure!(!comment.text.is_empty(), "第 {at} 行没有写内容");
            match post.comments.last_mut() {
                Some(last) if start.len() < line.len() => last.push(comment),
                _ => post.comments.push(vec![comment]),
            }
        }
        ensure!(!body.is_empty(), "帖子没有写内容");
        let count: usize = post.comments.iter().map(Vec::len).sum();
        ensure!(count <= MAX_COMMENTS, "评论太多了，最多 {MAX_COMMENTS} 条");
        post.text = body.join("\n");
        Ok(post)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "\u{feff}by: 17\r\nlevel：2\r\npicture: sea\r\nlikes: 12\r\n\r\n";

    fn post(text: &str) -> Result<Post> {
        Post::read(20001, &format!("{HEAD}{text}"))
    }

    #[test]
    fn a_post_has_a_text_and_groups_of_comments() {
        let post = post("Hello.\n\n#Sea\n@4 One\n  > Two\n  @17 Three\n> Four").unwrap();
        assert_eq!((post.by, post.level, post.likes), (17, Some(2), 12));
        assert_eq!((post.picture.as_str(), post.text.as_str()), ("sea", "Hello.\n#Sea"));
        let who: Vec<Vec<i32>> = post.comments.iter().map(|g| g.iter().map(|c| c.by).collect()).collect();
        assert_eq!(who, [vec![4, 1, 17], vec![1]]);
        assert_eq!(post.comments[0][1].text, "Two");
    }

    #[test]
    fn a_mistake_is_explained() {
        assert!(Post::read(1, "by: 17\n\nHello.").is_err(), "no picture");
        for wrong in ["", "@4 Only a comment", "Hello.\n@four Hi", "Hello.\n@4", "Hello.\n@4 Hi\nmore", "Hello.\n>"] {
            assert!(post(wrong).is_err(), "{wrong}");
        }
    }
}
