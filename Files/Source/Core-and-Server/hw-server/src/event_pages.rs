//! The original pages of past events, which the game no longer has. `Code-Generator/build_event_pages.py` collects them.
//! They are optional: without them the events borrow a page the game still has.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

const CATALOG: &str = "catalog.json";
const GAME_CATALOG: &str = "HorizonWalker_Data/StreamingAssets/aa/catalog.json";
/// Stands for the folder in the catalog; the patch gives it its value.
const FOLDER: &str = "{HorizonWalkerPS.EventPages}/";
/// The catalog of the game has 40 MB, and its hash is at the start.
const HEAD: u64 = 512;

#[derive(Deserialize)]
struct Catalog {
    #[serde(rename = "m_BuildResultHash")]
    build: String,
    #[serde(rename = "m_InternalIds")]
    ids: Vec<String>,
}

/// Fails unless every file is there and the collection was made for this version of the game.
pub fn check(folder: &Path, game: &Path) -> Result<(), String> {
    let read = fs::read_to_string(folder.join(CATALOG)).map_err(|e| format!("{CATALOG}: {e}"))?;
    let catalog: Catalog = serde_json::from_str(&read).map_err(|e| format!("{CATALOG}: {e}"))?;
    let mut head = String::new();
    let opened = File::open(game.join(GAME_CATALOG)).and_then(|f| f.take(HEAD).read_to_string(&mut head));
    opened.map_err(|e| format!("catalog of the game: {e}"))?;
    if catalog.build.is_empty() || !head.contains(&format!("\"m_BuildResultHash\":\"{}\"", catalog.build)) {
        return Err("made for another version of the game".into());
    }
    let mut files = catalog.ids.iter().filter_map(|id| id.strip_prefix(FOLDER));
    match files.find(|f| !folder.join(f).is_file()) {
        Some(missing) => Err(format!("{missing} is missing")),
        None => Ok(()),
    }
}

/// Adds the folder to the answer for the patch if the chosen event needs it.
pub fn add_folder(mut dates: String, folder: Option<&PathBuf>, game: Option<PathBuf>) -> String {
    let (Some(folder), Some(game)) = (folder, game) else { return dates };
    if dates.lines().any(|line| line.starts_with("page\t")) {
        match check(folder, &game) {
            Ok(()) => dates += &format!("\nfiles\t{}", folder.display()),
            Err(e) => tracing::warn!("the event borrows a page: {e}"),
        }
    }
    dates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_collection_for_this_game_counts() {
        let root = std::env::temp_dir().join(format!("hw_event_pages_{}", std::process::id()));
        let (folder, game) = (root.join("pages"), root.join("game"));
        let write = |path: PathBuf, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let answer = || add_folder("event\t9\npage\t9".into(), Some(&folder), Some(game.clone()));
        let plain = "event\t9\npage\t9";
        assert_eq!(answer(), plain, "nothing there");
        let ids = r#"["{Game}/a.bundle","{HorizonWalkerPS.EventPages}/b.bundle"]"#;
        write(folder.join(CATALOG), &format!(r#"{{"m_BuildResultHash":"new","m_InternalIds":{ids}}}"#));
        write(game.join(GAME_CATALOG), r#"{"m_LocatorId":"x","m_BuildResultHash":"new","#);
        assert_eq!(answer(), plain, "a file is missing");
        write(folder.join("b.bundle"), "");
        assert_eq!(answer(), format!("{plain}\nfiles\t{}", folder.display()));
        assert_eq!(add_folder("event\t20".into(), Some(&folder), Some(game.clone())), "event\t20");
        assert_eq!(add_folder(plain.into(), None, Some(game.clone())), plain);
        write(game.join(GAME_CATALOG), r#"{"m_LocatorId":"x","m_BuildResultHash":"newer","#);
        assert_eq!(answer(), plain, "the game was updated");
        write(folder.join(CATALOG), "{");
        assert_eq!(answer(), plain, "damaged");
        fs::remove_dir_all(root).unwrap();
    }
}
