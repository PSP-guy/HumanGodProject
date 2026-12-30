//! The folder with the mods, which of them are turned on, and what was made of them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3;

use crate::build::{build, Built, Game, Last, Tell};
use crate::manifest::Mod;

/// Another one makes all files again, see `build.rs` beside `src`.
const MAKER: &str = env!("HW_MODS_MAKER");
const CHOICE: &str = "enabled.json";
const RESULT: &str = "result.json";
/// What of it can be used again, see `Last`.
const MADE: &str = "made.json";
/// In the folder with everything that was made: how the files looked the last time, see `Seen`.
const SEEN: &str = "seen.json";
/// Where the files of the game are, from the folder of the game.
const GAME_FILES: &str = "HorizonWalker_Data/StreamingAssets/aa";

pub struct Library {
    /// Holds one folder for each mod.
    pub folder: PathBuf,
    /// Holds what is made. It can be deleted at any time.
    cache: PathBuf,
}

/// The mods that are turned on, in their order: a later one wins.
#[derive(Serialize, Deserialize, Default)]
struct Choice {
    enabled: Vec<String>,
}

/// Reading all files takes longer than looking at their sizes and times. If those are the same, the content is too.
#[derive(Serialize, Deserialize, Default)]
struct Seen {
    look: String,
    content: String,
}

/// A folder in the library.
pub struct Entry {
    pub id: String,
    pub is_on: bool,
    /// Or why it cannot be used.
    pub content: Result<Mod, String>,
}

impl Library {
    pub fn new(folder: PathBuf, cache: PathBuf) -> Self {
        Self { folder, cache }
    }

    fn enabled(&self) -> Vec<String> {
        let Ok(text) = fs::read(self.folder.join(CHOICE)) else { return Vec::new() };
        serde_json::from_slice::<Choice>(&text)
            .unwrap_or_else(|e| {
                tracing::warn!("the list of mods is damaged, all are off: {e}");
                Choice::default()
            })
            .enabled
    }

    /// The ones that are on come first, in their order, and then the others by name.
    pub fn list(&self) -> Vec<Entry> {
        let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.insert(entry.file_name().to_string_lossy().into_owned(), path);
            }
        }
        let read = |id: String, path: PathBuf, is_on| {
            let content = Mod::read(&path).map_err(|e| format!("{e:#}"));
            Entry { id, is_on, content }
        };
        let mut all: Vec<Entry> =
            self.enabled().into_iter().filter_map(|id| found.remove(&id).map(|path| read(id, path, true))).collect();
        all.extend(found.into_iter().map(|(id, path)| read(id, path, false)));
        all
    }

    /// Turns on exactly these, in this order.
    pub fn enable(&self, ids: &[String]) -> Result<()> {
        fs::create_dir_all(&self.folder)?;
        let (path, new) = (self.folder.join(CHOICE), self.folder.join("enabled.json.new"));
        fs::write(&new, serde_json::to_vec_pretty(&Choice { enabled: ids.to_vec() })?)?;
        fs::rename(&new, &path).context("无法保存 Mod 的设置")
    }

    /// Makes what the mods that are on need, or takes it from the last time.
    /// While the game runs it has the files open, so nothing new is made then.
    pub fn prepare(&self, game: &Path, can_make: bool, tell: Tell) -> Result<Built> {
        self.prepare_inner(game, can_make, tell, false).map(|(built, _)| built)
    }

    /// The previous cache can still be in use if importing the new set fails.
    pub fn prepare_import(&self, game: &Path, tell: Tell) -> Result<(Built, Option<PathBuf>)> {
        self.prepare_inner(game, true, tell, true)
    }

    /// Only discard generated caches once the new selection has committed.
    pub fn finish_import(&self, current: &Path) {
        self.prune_cache(Some(current));
    }

    /// Discards generated caches when no mods remain enabled.
    pub fn clear_cache(&self) {
        self.prune_cache(None);
    }

    fn prune_cache(&self, keep: Option<&Path>) {
        for e in fs::read_dir(&self.cache).into_iter().flatten().flatten() {
            let path = e.path();
            let generated =
                e.file_name().to_str().is_some_and(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit()));
            if generated
                && keep != Some(path.as_path())
                && e.file_type().is_ok_and(|t| t.is_dir())
                && path.join(MADE).is_file()
            {
                if let Err(e) = fs::remove_dir_all(&path) {
                    tracing::warn!("cannot delete old files of mods: {e}");
                }
            }
        }
    }

    fn prepare_inner(
        &self,
        game: &Path,
        can_make: bool,
        tell: Tell,
        importing: bool,
    ) -> Result<(Built, Option<PathBuf>)> {
        let mods: Vec<Mod> = self.list().into_iter().filter(|e| e.is_on).filter_map(|e| e.content.ok()).collect();
        if mods.is_empty() {
            return Ok((Built::default(), None));
        }
        let files = game.join(GAME_FILES);
        let folder = self.cache.join(self.name(&files.join("catalog.json"), &mods)?);
        if let Some(built) = read::<Built>(&folder.join(RESULT)) {
            if !importing || built.problems.is_empty() {
                return Ok((built, Some(folder)));
            }
        }
        let old = || fs::read_dir(&self.cache).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
        if !can_make {
            return Ok((old().find_map(|folder| read(&folder.join(RESULT))).unwrap_or_default(), None));
        }
        // Without its result a folder is not complete.
        let last = old().filter(|p| *p != folder && p.join(RESULT).is_file()).find_map(|folder| {
            let made = read(&folder.join(MADE))?;
            Some(Last { folder, made })
        });
        let last = last.unwrap_or_default();
        // The game may still have old files open. They go away the next time.
        let forget = |folder: PathBuf| {
            if let Err(e) = fs::remove_dir_all(folder) {
                tracing::warn!("cannot delete old files of mods: {e}");
            }
        };
        if !importing {
            old().filter(|folder| *folder != last.folder).for_each(forget);
        }
        let start = std::time::Instant::now();
        let game = Game::open(&files)?;
        let make = || -> Result<_> {
            let (built, made) = build(&game, &mods, &folder, &last, tell)?;
            if importing {
                if let Some((id, why)) = built.problems.iter().next() {
                    anyhow::bail!("「{id}」不能用，请检查 Mod 冲突或磁盘空间：{why}");
                }
            }
            fs::write(folder.join(MADE), serde_json::to_vec(&made)?)?;
            // Comes last: without it everything is made again.
            fs::write(folder.join(RESULT), serde_json::to_vec(&built)?)?;
            Ok((built, made))
        };
        let (built, made) = make().inspect_err(|_| {
            if importing && folder.is_dir() {
                forget(folder.clone());
            }
        })?;
        let again = made.keys().filter(|stamp| last.made.contains_key(*stamp)).count();
        if !importing && !last.folder.as_os_str().is_empty() {
            forget(last.folder);
        }
        let ms = start.elapsed().as_millis();
        tracing::info!(
            "{} mods are ready after {ms} ms, {again} of {} parts are from the last time",
            mods.len(),
            made.len()
        );
        Ok((built, Some(folder)))
    }

    /// The name of the folder for these mods: another one when their content, their order, the game or `MAKER` is another.
    fn name(&self, catalog: &Path, mods: &[Mod]) -> Result<String> {
        let mut files = vec![catalog.to_path_buf()];
        for m in mods {
            collect(&m.folder, &mut files)?;
        }
        let stamp = |add: &dyn Fn(&Path, &mut Xxh3) -> Result<()>| {
            let mut hash = Xxh3::new();
            hash.update(MAKER.as_bytes());
            for file in &files {
                hash.update(format!("\n{}\n", file.display()).as_bytes());
                add(file, &mut hash).with_context(|| format!("无法读取 {}", file.display()))?;
            }
            anyhow::Ok(format!("{:032x}", hash.digest128()))
        };
        let look = stamp(&|file, hash| {
            let info = file.metadata()?;
            let time = info.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            hash.update(format!("{} {time}", info.len()).as_bytes());
            Ok(())
        })?;
        let path = self.cache.join(SEEN);
        if let Some(seen) = read::<Seen>(&path).filter(|seen| seen.look == look && !seen.content.is_empty()) {
            return Ok(seen.content);
        }
        let content = stamp(&|file, hash| {
            use std::io::Read;
            let mut input = fs::File::open(file)?;
            hash.update(&(input.metadata()?.len() as usize).to_le_bytes());
            let mut buffer = [0; 64 * 1024];
            loop {
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            Ok(())
        })?;
        // It only saves time.
        let seen = Seen { look, content: content.clone() };
        let kept = fs::create_dir_all(&self.cache).and_then(|()| fs::write(path, serde_json::to_vec(&seen)?));
        if let Err(e) = kept {
            tracing::warn!("cannot remember how the mods look: {e}");
        }
        Ok(content)
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// All files in a folder, in an order that is always the same.
fn collect(folder: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let paths = fs::read_dir(folder).with_context(|| format!("无法读取 {}", folder.display()))?;
    let mut paths = paths.map(|e| Ok(e?.path())).collect::<Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_cache_removes_only_generated_folders_with_made_marker() {
        let root = std::env::temp_dir().join(format!("hw-mods-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache = root.join("mods_cache");
        let generated = cache.join("0123456789abcdef0123456789abcdef");
        let without_marker = cache.join("fedcba9876543210fedcba9876543210");
        let custom = cache.join("user_notes");
        fs::create_dir_all(&generated).unwrap();
        fs::write(generated.join(MADE), "{}").unwrap();
        fs::create_dir_all(&without_marker).unwrap();
        fs::create_dir_all(&custom).unwrap();
        fs::write(custom.join(MADE), "{}").unwrap();
        fs::write(cache.join(SEEN), "{}").unwrap();

        let library = Library::new(root.join("mods"), cache.clone());
        library.clear_cache();

        assert!(!generated.exists());
        assert!(without_marker.is_dir());
        assert!(custom.join(MADE).is_file());
        assert!(cache.join(SEEN).is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
