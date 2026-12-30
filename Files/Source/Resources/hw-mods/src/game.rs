//! Read-only game catalog index and AssetBundle handle (`Game` and `Open`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use hw_core::table::SOURCES;
use serde_json::Value as Json;
use xxhash_rust::xxh3::xxh3_128;

use crate::bundle::Bundle;
use crate::catalog::{Catalog, Place};
use crate::slots::renamed;
use crate::things::{Things, BUNDLE, SOUND, SPRITE, TEXTURE};
use crate::value::Value;
use crate::{picture, sound};

const CAB: &[u8] = b"CAB-";
const CAB_LENGTH: usize = 32;

/// The files of the game.
pub struct Game {
    pub(crate) catalog: Catalog,
    files: HashMap<String, PathBuf>,
    /// One thing of each class.
    pub(crate) classes: HashMap<String, Place>,
    /// The pictures and sounds that have a path as their key, by name.
    names: HashMap<String, Vec<String>>,
    /// What was asked for before, see `keys_with` and `source`.
    words: Mutex<HashMap<String, Arc<Vec<String>>>>,
    sources: Mutex<HashMap<String, Arc<Json>>>,
}

impl Game {
    /// `folder` is the one with `catalog.json`.
    pub fn open(folder: &Path) -> Result<Self> {
        let catalog = Catalog::read(&folder.join("catalog.json"))?;
        let mut files = HashMap::new();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).with_context(|| format!("无法读取 {}", folder.display()))? {
                let path = entry?.path();
                if path.is_dir() {
                    folders.push(path);
                } else if let Some(name) = path.file_name() {
                    files.insert(name.to_string_lossy().to_ascii_lowercase(), path);
                }
            }
        }
        let mut keys: Vec<&str> = catalog.keys().collect();
        keys.sort_unstable();
        let (mut classes, mut names) = (HashMap::new(), HashMap::<_, Vec<_>>::new());
        for key in keys {
            for place in catalog.find(key) {
                if !catalog.files(*place).is_empty() {
                    classes.entry(catalog.class(*place).to_string()).or_insert(*place);
                }
            }
            if let Some((name, _)) = key.rsplit('/').next().filter(|n| *n != key).and_then(|n| n.rsplit_once('.')) {
                names.entry(name.to_string()).or_default().push(key.to_string());
            }
        }
        Ok(Self { catalog, files, classes, names, words: Mutex::default(), sources: Mutex::default() })
    }

    pub(crate) fn path(&self, file: &str) -> Result<&Path> {
        let path = self.files.get(&file.to_ascii_lowercase());
        Ok(path.with_context(|| format!("游戏文件不完整，缺少 {file}"))?)
    }

    pub(crate) fn read(&self, file: &str) -> Result<Open> {
        Open::read(&fs::read(self.path(file)?)?).with_context(|| format!("无法读取游戏文件 {file}"))
    }

    /// Everything of a class with this name or this path.
    pub(crate) fn find(&self, name: &str, class: &str) -> Option<Place> {
        let paths = self.names.get(name).into_iter().flatten().map(String::as_str);
        let mut places = std::iter::once(name).chain(paths).flat_map(|key| self.catalog.find(key));
        places.find(|p| self.catalog.class(**p) == class).copied()
    }

    /// The keys with this word in them, sorted.
    pub(crate) fn keys_with(&self, word: &str) -> Arc<Vec<String>> {
        let find = || {
            let keys = self.catalog.keys().filter(|k| renamed(k, word, "").is_some());
            let mut keys: Vec<String> = keys.map(str::to_string).collect();
            keys.sort_unstable();
            Arc::new(keys)
        };
        let mut words = self.words.lock().unwrap_or_else(PoisonError::into_inner);
        words.entry(word.into()).or_insert_with(find).clone()
    }

    /// An original table of the server.
    pub(crate) fn source(&self, name: &str) -> Result<Arc<Json>> {
        let mut sources = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = sources.get(name) {
            return Ok(known.clone());
        }
        let found = SOURCES.iter().find(|s| s.0 == name).context("an unknown table")?;
        let found: Arc<Json> = Arc::new(serde_json::from_str(found.1)?);
        sources.insert(name.into(), found.clone());
        Ok(found)
    }
}

/// A Unity AssetBundle opened for modification or cloning.
pub(crate) struct Open {
    pub(crate) bundle: Bundle,
    pub(crate) things: Things,
}

impl Open {
    pub(crate) fn read(data: &[u8]) -> Result<Self> {
        let mut bundle = Bundle::read(data)?;
        let things = Things::read(&bundle.main()?.data)?;
        Ok(Self { bundle, things })
    }

    pub(crate) fn write(&mut self) -> Result<Vec<u8>> {
        self.bundle.main()?.data = self.things.write();
        Ok(self.bundle.write())
    }

    /// What is in the file under this name, and has this class.
    pub(crate) fn thing(&self, name: &str, class: i32) -> Result<i64> {
        Ok(self.named(name, class)?.0)
    }

    /// The same with the name as the file has it: the game finds only that one, and Unity writes small letters.
    pub(crate) fn named(&self, name: &str, class: i32) -> Result<(i64, String)> {
        for id in self.things.of(BUNDLE) {
            let mut bundle = self.things.get(id)?;
            for entry in bundle.field("m_Container")?.list()? {
                let own = entry
                    .get("first")
                    .and_then(Value::text)
                    .filter(|n| n.eq_ignore_ascii_case(name))
                    .map(|n| n.to_string());
                let asset = entry.get("second").and_then(|s| s.get("asset")?.get("m_PathID")?.whole());
                if let (Some(asset), Some(own)) = (asset.filter(|a| self.things.class(*a) == Some(class)), own) {
                    return Ok((asset, own));
                }
            }
        }
        anyhow::bail!("游戏文件里没有「{name}」")
    }

    pub(crate) fn put_picture(&mut self, name: &str, file: &Path) -> Result<()> {
        let texture = self.thing(name, TEXTURE)?;
        picture::replace(&mut self.things, texture, &picture::read(&fs::read(file)?)?)
    }

    /// Some windows ask for a picture again by the name it has inside, so a copy must not keep the name of the original.
    pub(crate) fn name_picture(&mut self, id: &str, name: &str) -> Result<()> {
        for class in [TEXTURE, SPRITE] {
            if let Ok(thing) = self.thing(id, class) {
                self.things.change(thing, |t| {
                    t.field("m_Name")?.set_text(name);
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    pub(crate) fn put_sound(&mut self, name: &str, file: &Path) -> Result<()> {
        let id = self.thing(name, SOUND)?;
        let new = sound::read(&fs::read(file)?)?;
        let store = sound::store(&self.things.get(id)?).context("这个声音不能替换")?;
        let store = self.bundle.files.iter_mut().find(|f| f.name == store).context("这个声音不能替换")?;
        sound::replace(&mut self.things, id, &mut store.data, &new)
    }

    /// The names of the files inside, which other files use to refer to it.
    pub(crate) fn cabs(&self) -> Vec<Vec<u8>> {
        let names = self.bundle.files.iter().filter(|f| !f.name.contains('.'));
        names.filter_map(|f| f.name.to_ascii_lowercase().strip_prefix("cab-").map(|n| n.as_bytes().to_vec())).collect()
    }

    pub(crate) fn refers_to(&self, cabs: &HashSet<Vec<u8>>) -> bool {
        let paths = self.things.others.iter().map(|o| o.1.to_ascii_lowercase());
        paths.into_iter().any(|p| cabs.iter().any(|c| p.as_bytes().windows(c.len()).any(|w| w == c)))
    }

    /// Makes it a file of its own: other names inside, also for what it has with other new files.
    pub(crate) fn detach(&mut self, names: &HashMap<Vec<u8>, Vec<u8>>, folder: &str) -> Result<()> {
        for id in self.things.of(BUNDLE) {
            self.things.change(id, |bundle| {
                for entry in bundle.field("m_Container")?.list()? {
                    let name = entry.field("first")?;
                    let new = format!("{folder}{}", name.text().context("a thing without name")?);
                    name.set_text(&new);
                }
                Ok(())
            })?;
        }
        let file = self.bundle.main()?;
        file.data = self.things.write();
        rename_cabs(&mut file.data, names);
        self.things = Things::read(&file.data)?;
        for file in &mut self.bundle.files {
            let mut name = std::mem::take(&mut file.name).into_bytes();
            rename_cabs(&mut name, names);
            file.name = String::from_utf8(name)?;
        }
        Ok(())
    }
}

/// The new names have the same length, so nothing moves.
pub(crate) fn rename_cabs(data: &mut [u8], names: &HashMap<Vec<u8>, Vec<u8>>) {
    let mut at = 0;
    while let Some(found) = data[at..].windows(CAB.len()).position(|w| w.eq_ignore_ascii_case(CAB)) {
        at += found + CAB.len();
        let Some(name) = data.get_mut(at..at + CAB_LENGTH) else { return };
        if let Some(new) = names.get(&name.to_ascii_lowercase()) {
            name.copy_from_slice(new);
        }
    }
}

pub(crate) fn new_cab(old: &[u8], salt: &str) -> Vec<u8> {
    format!("{:032x}", xxh3_128(&[old, salt.as_bytes()].concat())).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_inside_of_files_are_replaced_in_place() {
        let old = b"3e6a923df1f0c889ad288de3aad11c6f".to_vec();
        let new = new_cab(&old, "x");
        let mut data = [b"archive:/CAB-", &old[..], b"/cab-", &old[..], b" CAB-short"].concat();
        let length = data.len();
        rename_cabs(&mut data, &HashMap::from([(old.clone(), new.clone())]));
        assert_eq!(data.len(), length);
        assert_eq!(data, [b"archive:/CAB-", &new[..], b"/cab-", &new[..], b" CAB-short"].concat());
    }
}
