//! Posts, for new heroes and for those of the game.

use std::collections::BTreeSet;

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value as Json};

use super::photos::POSTED;
use super::talk::{object, AT_ONCE};
use super::{one, Work};
use crate::chat::PROTAGONIST;
use crate::manifest::{Files, Text};
use crate::post::Post;

/// `FriendshipContentsTrigger`: a hero has this level of friendship.
const WITH_LEVEL: i32 = 6;
/// The columns of a post and a comment without anything special come from here.
const LIKE_POST: i32 = 2;
const LIKE_COMMENT: i32 = 4;
/// Comments have numbers of their own: the number of the post, and then so many for each.
const COMMENTS: i32 = 1000;
/// As the game writes them in its own posts.
const TAGS: &str = "<color=#5B8BAD>";

/// Lines of tags have their own color.
fn colored(text: &str) -> String {
    let line = |line: &str| if line.starts_with('#') { format!("{TAGS}{line}</color>") } else { line.to_string() };
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

impl Work<'_> {
    pub(super) fn posts(&mut self, posts: &[Post], files: &Files) -> Result<()> {
        for name in posts.iter().map(|p| &p.picture).collect::<BTreeSet<_>>() {
            self.photo(POSTED, name, files)?;
        }
        posts.iter().try_for_each(|post| self.post(post).with_context(|| format!("帖子 {} 做不出来", post.id)))
    }

    fn post(&mut self, post: &Post) -> Result<()> {
        let (id, by) = (post.id, post.by);
        let (trigger, who, level) = post.level.map_or((AT_ONCE, 0, 0), |level| (WITH_LEVEL, by, level));
        let none = json!({"FriendshipContentsTrigger": 0, "MainValue": "0", "SubValue": 0});
        let first = json!({"FriendshipContentsTrigger": trigger, "MainValue": who.to_string(), "SubValue": level});
        // The game leaves the texts after the first one empty too.
        let text = |n: i32| format!("AppBoard.AppBoardUpLoadTexts.Text{n}.{id}");
        let set = object(json!({
            "AppBoardID": id, "AppBoardEditorHeroID": by, "AppBoardImageFileName": post.picture,
            "AppBoardLikeNumber": post.likes, "appContentsTriggers": [first, none, none],
            "AppBoardUpLoadTexts": {"text1": text(1), "text2": text(2), "text3": text(3), "text4": text(4)},
        }));
        self.add_rows("AppBoard", &one("AppBoardID", json!(LIKE_POST)), &set)?;
        self.texts.insert(text(1), Text::All(colored(&post.text)));
        let mut replies: Vec<Json> = Vec::new();
        let mut key = id * COMMENTS;
        for (group, comments) in (1..).zip(&post.comments) {
            for (step, comment) in (1..).zip(comments) {
                key += 1;
                let is_player = comment.by == PROTAGONIST;
                ensure!(is_player || self.has_friendship(comment.by)?, "没有编号 {} 的护卫", comment.by);
                if is_player {
                    replies.push(json!([group, step, by]));
                }
                let set = object(json!({
                    "CommentKey": key, "AppBoardID": id, "AppBoardCommentGroup": group, "AppBoardCommentKey": step,
                    "CommenterID": comment.by, "CommentGiveFriendshipPointHeroID": if is_player { by } else { 0 },
                }));
                self.add_rows("AppBoardComment", &one("CommentKey", json!(LIKE_COMMENT)), &set)?;
                self.texts.insert(format!("AppBoardComment.CommentText.{key}"), Text::All(comment.text.clone()));
            }
        }
        self.offer(by, "heroDefaultAppBoardIDList", id)?;
        let row = json!({"hero": by, "event": 0, "groups": post.comments.len(), "replies": replies});
        self.tell_server("chat", json!({"boards": {id.to_string(): row}}));
        Ok(())
    }

    fn has_friendship(&mut self, hero: i32) -> Result<bool> {
        Ok(!self.table("Friendship")?.matching(&one("FriendshipHeroCharacterID", json!(hero)))?.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_have_a_color() {
        assert_eq!(colored("Hello #1.\n#Sea #Sun"), "Hello #1.\n<color=#5B8BAD>#Sea #Sun</color>");
    }
}
