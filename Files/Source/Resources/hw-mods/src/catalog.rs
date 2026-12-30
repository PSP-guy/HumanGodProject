//! The list of everything the game can load: reads the one of the game and writes a second one for the mods.
//! The format is that of Addressables 1.22, `ContentCatalogData`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::bundle::Reader;

const BUNDLES: &str = "UnityEngine.ResourceManagement.ResourceProviders.AssetBundleProvider";

#[derive(Deserialize, Serialize, Clone, PartialEq)]
pub struct Type {
    #[serde(rename = "m_AssemblyName")]
    assembly: String,
    #[serde(rename = "m_ClassName")]
    pub class: String,
}

#[derive(Deserialize, Serialize)]
struct Raw {
    #[serde(rename = "m_LocatorId")]
    locator: String,
    #[serde(rename = "m_BuildResultHash")]
    build: String,
    #[serde(rename = "m_InstanceProviderData")]
    instances: Json,
    #[serde(rename = "m_SceneProviderData")]
    scenes: Json,
    #[serde(rename = "m_ResourceProviderData")]
    resources: Json,
    #[serde(rename = "m_ProviderIds")]
    providers: Vec<String>,
    #[serde(rename = "m_InternalIds")]
    ids: Vec<String>,
    #[serde(rename = "m_KeyDataString")]
    keys: String,
    #[serde(rename = "m_BucketDataString")]
    buckets: String,
    #[serde(rename = "m_EntryDataString")]
    entries: String,
    #[serde(rename = "m_ExtraDataString")]
    extra: String,
    #[serde(rename = "m_resourceTypes")]
    types: Vec<Type>,
    #[serde(rename = "m_InternalIdPrefixes")]
    prefixes: Vec<String>,
}

/// Something that can be loaded, or a file.
#[derive(Clone, Copy)]
struct Entry {
    id: usize,
    provider: usize,
    /// The key under which its files are.
    files: Option<usize>,
    options: Option<usize>,
    kind: usize,
}

/// The catalog of the game.
pub struct Catalog {
    raw: Raw,
    entries: Vec<Entry>,
    buckets: Vec<Vec<u32>>,
    /// By key: the bucket.
    keys: HashMap<String, usize>,
    extra: Vec<u8>,
}

/// A number of an entry in the catalog of the game.
pub type Place = u32;

impl Catalog {
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
        let mut raw: Raw = serde_json::from_slice(&text).context("the catalog of the game cannot be read")?;
        let decode = |text: &mut String| STANDARD.decode(std::mem::take(text)).context("the catalog is damaged");
        let (key_data, bucket_data) = (decode(&mut raw.keys)?, decode(&mut raw.buckets)?);
        let (entry_data, extra) = (decode(&mut raw.entries)?, decode(&mut raw.extra)?);

        let r = &mut Reader::new(&entry_data);
        let place = |v: [u8; 4]| usize::try_from(i32::from_le_bytes(v)).ok();
        let mut entries = Vec::new();
        for _ in 0..r.count()? {
            let id = place(r.array()?).context("an entry without id")?;
            let provider = place(r.array()?).context("an entry without provider")?;
            let files = place(r.array()?);
            r.bytes(4)?;
            let options = place(r.array()?);
            r.bytes(4)?;
            let kind = place(r.array()?).context("an entry without type")?;
            ensure!(id < raw.ids.len() && provider < raw.providers.len() && kind < raw.types.len(), "damaged entry");
            entries.push(Entry { id, provider, files, options, kind });
        }
        let r = &mut Reader::new(&bucket_data);
        let (mut buckets, mut keys) = (Vec::new(), HashMap::new());
        for number in 0..r.count()? {
            let at = place(r.array()?).context("a key without place")?;
            let places = (0..r.count()?).map(|_| Ok(u32::from_le_bytes(r.array()?))).collect::<Result<Vec<Place>>>()?;
            ensure!(places.iter().all(|p| (*p as usize) < entries.len()), "damaged key");
            buckets.push(places);
            let mut k = Reader::starting(&key_data, at);
            let key = match k.array::<1>()?[0] {
                0 => {
                    let length = k.count()?;
                    String::from_utf8(k.bytes(length)?.to_vec())?
                }
                1 => {
                    let length = k.count()?;
                    utf16(k.bytes(length)?)?
                }
                _ => continue,
            };
            keys.insert(key, number);
        }
        Ok(Self { raw, entries, buckets, keys, extra })
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    pub fn find(&self, key: &str) -> &[Place] {
        self.keys.get(key).map_or(&[], |k| &self.buckets[*k])
    }

    /// The name it has inside of its file.
    pub fn id(&self, place: Place) -> String {
        let id = &self.raw.ids[self.entries[place as usize].id];
        let prefix =
            id.split_once('#').and_then(|(n, rest)| Some((self.raw.prefixes.get(n.parse::<usize>().ok()?)?, rest)));
        prefix.map_or_else(|| id.clone(), |(prefix, rest)| format!("{prefix}{rest}"))
    }

    /// Without the namespace, such as `Texture2D`.
    pub fn class(&self, place: Place) -> &str {
        let class = &self.raw.types[self.entries[place as usize].kind].class;
        class.rsplit('.').next().unwrap_or(class)
    }

    /// The files it needs, its own first.
    pub fn files(&self, place: Place) -> &[Place] {
        self.entries[place as usize].files.and_then(|f| self.buckets.get(f)).map_or(&[], Vec::as_slice)
    }

    /// The name of a file without its folder.
    pub fn file_name(&self, place: Place) -> Option<String> {
        let is_file = self.raw.providers[self.entries[place as usize].provider] == BUNDLES;
        is_file.then(|| self.id(place).rsplit(['/', '\\']).next().unwrap_or_default().to_string())
    }

    pub fn own_file(&self, place: Place) -> Option<String> {
        self.file_name(*self.files(place).first()?)
    }

    fn options(&self, place: Place) -> Result<&[u8]> {
        let start = self.entries[place as usize].options.context("a file without options")?;
        let r = &mut Reader::starting(&self.extra, start);
        r.bytes(1)?;
        for _ in 0..2 {
            let length = r.array::<1>()?[0];
            r.bytes(length.into())?;
        }
        let length = r.count()?;
        r.bytes(length)?;
        Ok(r.since(start))
    }
}

fn utf16(bytes: &[u8]) -> Result<String> {
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    Ok(String::from_utf16(&units)?)
}

/// Options of a file of the game, changed for one of a mod. The game must not check it against the original.
fn own_options(like: &[u8], name: &str, size: u64) -> Result<Vec<u8>> {
    let r = &mut Reader::new(like);
    r.bytes(1)?;
    for _ in 0..2 {
        let length = r.array::<1>()?[0];
        r.bytes(length.into())?;
    }
    let head = r.since(0).to_vec();
    let length = r.count()?;
    let mut options: serde_json::Map<String, Json> = serde_json::from_str(&utf16(r.bytes(length)?)?)?;
    for (key, value) in
        [("m_Hash", "".into()), ("m_Crc", 0.into()), ("m_BundleName", name.into()), ("m_BundleSize", size.into())]
    {
        options.insert(key.into(), value);
    }
    let text: Vec<u8> = serde_json::to_string(&options)?.encode_utf16().flat_map(u16::to_le_bytes).collect();
    Ok([&head[..], &(text.len() as i32).to_le_bytes(), &text].concat())
}

/// A file in the new catalog.
pub type File = usize;

/// The catalog of the mods.
pub struct Writer<'a> {
    game: &'a Catalog,
    ids: Vec<String>,
    id_places: HashMap<String, usize>,
    entries: Vec<[i32; 7]>,
    keys: Vec<(String, Vec<i32>)>,
    key_places: HashMap<String, usize>,
    /// What is said about each file.
    options: Vec<Options>,
    files: HashMap<String, File>,
}

enum Options {
    /// The same as in the game.
    Known(Vec<u8>),
    /// It has the size of the file in it, which is made later.
    Own { path: PathBuf, name: String, like: Place },
}

impl<'a> Writer<'a> {
    pub fn new(game: &'a Catalog) -> Self {
        Self {
            game,
            ids: Vec::new(),
            id_places: HashMap::new(),
            entries: Vec::new(),
            keys: Vec::new(),
            key_places: HashMap::new(),
            options: Vec::new(),
            files: HashMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn id(&mut self, id: String) -> i32 {
        let next = self.ids.len();
        let place = *self.id_places.entry(id.clone()).or_insert(next);
        if place == next {
            self.ids.push(id);
        }
        place as i32
    }

    fn key(&mut self, key: &str) -> usize {
        let next = self.keys.len();
        let place = *self.key_places.entry(key.into()).or_insert(next);
        if place == next {
            self.keys.push((key.into(), Vec::new()));
        }
        place
    }

    /// Adds an entry under a key. The key can have several, one for each type.
    fn add(&mut self, key: &str, id: String, provider: usize, files: i32, options: i32, kind: usize) -> usize {
        let (id, key) = (self.id(id), self.key(key));
        let place = self.entries.len();
        self.entries.push([id, provider as i32, files, 0, options, key as i32, kind as i32]);
        self.keys[key].1.push(place as i32);
        place
    }

    /// A file of the game.
    pub fn game_file(&mut self, place: Place) -> Result<File> {
        let id = self.game.id(place);
        let name = id.clone();
        if let Some(file) = self.files.get(&name) {
            return Ok(*file);
        }
        let options = self.game.options(place)?.to_vec();
        self.file(name, id, place, Options::Known(options))
    }

    /// A file of a mod, which has to be there when the catalog is written. `like` is any file of the game.
    pub fn own_file(&mut self, path: &Path, like: Place) -> Result<File> {
        let id = path.to_string_lossy().into_owned();
        if let Some(file) = self.files.get(&id) {
            return Ok(*file);
        }
        let name = format!("HorizonWalkerPS-{}", self.files.len());
        self.file(id.clone(), id, like, Options::Own { path: path.into(), name, like })
    }

    fn file(&mut self, name: String, id: String, like: Place, options: Options) -> Result<File> {
        let entry = self.game.entries[like as usize];
        let at = self.options.len() as i32;
        self.options.push(options);
        let file = self.add(&format!("file {name}"), id, entry.provider, -1, at, entry.kind);
        self.files.insert(name, file);
        Ok(file)
    }

    /// Something that can be loaded under `key`: `id` is its name in the first of the files. `like` is one of the
    /// same class in the game.
    pub fn thing(&mut self, key: &str, id: String, files: &[File], like: Place) {
        let entry = self.game.entries[like as usize];
        let list = format!("files {files:?}");
        let list_key = self.key(&list);
        if self.keys[list_key].1.is_empty() {
            self.keys[list_key].1 = files.iter().map(|f| *f as i32).collect();
        }
        // The last one wins.
        let same_kind = |e: &i32| self.entries[*e as usize][6] == entry.kind as i32;
        if let Some(old) = self.key_places.get(key).and_then(|k| self.keys[*k].1.iter().position(same_kind)) {
            let key = self.key_places[key];
            self.keys[key].1.remove(old);
        }
        self.add(key, id, entry.provider, list_key as i32, -1, entry.kind);
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|key| key.0.as_str())
    }

    /// Offers something of this class that is here under `key` with another name too, if there is one.
    pub fn also(&mut self, other: &str, key: &str, class: &str) -> bool {
        let is_class = |e: &&i32| {
            let name = &self.game.raw.types[self.entries[**e as usize][6] as usize].class;
            name.rsplit('.').next() == Some(class)
        };
        let found = self.key_places.get(key).and_then(|k| self.keys[*k].1.iter().find(is_class).copied());
        if let Some(entry) = found {
            let other = self.key(other);
            self.keys[other].1 = vec![entry];
        }
        found.is_some()
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        let (mut keys, mut buckets) =
            (self.keys.len().to_le_bytes()[..4].to_vec(), self.keys.len().to_le_bytes()[..4].to_vec());
        let number = |n: usize| (n as i32).to_le_bytes();
        for (key, entries) in &self.keys {
            buckets.extend(number(keys.len()));
            buckets.extend(number(entries.len()));
            buckets.extend(entries.iter().flat_map(|e| e.to_le_bytes()));
            let (kind, text) = match key.is_ascii() {
                true => (0, key.as_bytes().to_vec()),
                false => (1, key.encode_utf16().flat_map(u16::to_le_bytes).collect()),
            };
            keys.push(kind);
            keys.extend(number(text.len()));
            keys.extend(text);
        }
        let (mut extra, mut places) = (Vec::new(), Vec::new());
        for options in &self.options {
            places.push(extra.len() as i32);
            match options {
                Options::Known(options) => extra.extend(options),
                Options::Own { path, name, like } => {
                    let size = path.metadata().with_context(|| format!("缺少 {}", path.display()))?.len();
                    extra.extend(own_options(self.game.options(*like)?, name, size)?);
                }
            }
        }
        let mut entries = number(self.entries.len()).to_vec();
        for mut entry in self.entries.iter().copied() {
            if let Ok(options) = usize::try_from(entry[4]) {
                entry[4] = places[options];
            }
            entries.extend(entry.iter().flat_map(|v| v.to_le_bytes()));
        }
        let raw = &self.game.raw;
        Ok(serde_json::to_vec(&Raw {
            locator: "HorizonWalkerPS.Mods".into(),
            build: raw.build.clone(),
            instances: raw.instances.clone(),
            scenes: raw.scenes.clone(),
            resources: raw.resources.clone(),
            providers: raw.providers.clone(),
            ids: self.ids.clone(),
            keys: STANDARD.encode(keys),
            buckets: STANDARD.encode(buckets),
            entries: STANDARD.encode(entries),
            extra: STANDARD.encode(&extra),
            types: raw.types.clone(),
            prefixes: Vec::new(),
        })?)
    }
}
