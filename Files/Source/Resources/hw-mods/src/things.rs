//! The main file of a bundle: its things, and the other files they refer to.

use std::collections::BTreeSet;

use anyhow::{ensure, Context, Result};

use crate::bundle::Reader;
use crate::value::{self, Node, Value};

pub const TEXTURE: i32 = 28;
pub const TEXT: i32 = 49;
pub const MOTION: i32 = 74;
pub const SOUND: i32 = 83;
pub const BUNDLE: i32 = 142;
pub const SPRITE: i32 = 213;

const VERSION: u32 = 22;
pub const SCRIPT: i32 = 114;
const HEADER: usize = 48;
/// Where a kind has the place of its script: after its class and a mark.
const KIND_SCRIPT: usize = 5;

pub struct Kind {
    pub class: i32,
    nodes: Vec<Node>,
    /// As it is in the file.
    data: Vec<u8>,
}

impl Kind {
    /// The hashes of the script and of the description.
    fn hashes(&self) -> &[u8] {
        &self.data[KIND_SCRIPT + 2..][..if self.class == SCRIPT { 32 } else { 16 }]
    }

    /// The place of its script in the list of the file.
    fn script(&self) -> Option<usize> {
        let at = i16::from_le_bytes([self.data[KIND_SCRIPT], self.data[KIND_SCRIPT + 1]]);
        usize::try_from(at).ok()
    }
}

pub struct Thing {
    pub id: i64,
    kind: usize,
    data: Vec<u8>,
}

/// What is not needed here stays as it is, as bytes.
pub struct Things {
    before_kinds: Vec<u8>,
    kinds: Vec<Kind>,
    all: Vec<Thing>,
    /// The scripts the kinds ask for: the number of the file and the id in it.
    scripts: Vec<(i32, i64)>,
    /// What comes before the path of another file, and the path.
    pub others: Vec<(Vec<u8>, String)>,
    after: Vec<u8>,
}

fn be32(r: &mut Reader) -> Result<u32> {
    Ok(u32::from_be_bytes(r.array()?))
}

fn read_kind(r: &mut Reader) -> Result<Kind> {
    let start = r.at;
    let class = i32::from_le_bytes(r.array()?);
    r.bytes(3)?;
    r.bytes(if class == SCRIPT { 32 } else { 16 })?;
    let nodes = value::read_nodes(r)?;
    let depends = r.count()?;
    r.bytes(depends * 4)?;
    Ok(Kind { class, nodes, data: r.since(start).to_vec() })
}

impl Things {
    pub fn read(data: &[u8]) -> Result<Self> {
        let r = &mut Reader::new(data);
        r.bytes(8)?;
        let version = be32(r)?;
        ensure!(version == VERSION, "version {version} of the content is not known");
        r.bytes(4)?;
        ensure!(r.array::<4>()?[0] == 0, "the content is made for another kind of computer");
        // Unity does not open a file in which this is only one byte more than there is.
        let content = be32(r)? as usize;
        r.bytes(8)?;
        let start = i64::from_be_bytes(r.array()?) as usize;
        r.at = HEADER;
        r.text()?;
        r.bytes(4)?;
        ensure!(r.array::<1>()? == [1], "the content has no description");
        let before_kinds = r.since(HEADER).to_vec();
        let kinds = (0..r.count()?).map(|_| read_kind(r)).collect::<Result<Vec<_>>>()?;
        let mut all = Vec::new();
        for _ in 0..r.count()? {
            r.align(4);
            let (id, from) = (i64::from_le_bytes(r.array()?), i64::from_le_bytes(r.array()?) as usize);
            let (size, kind) = (u32::from_le_bytes(r.array()?) as usize, r.count()?);
            ensure!(kind < kinds.len(), "a thing of an unknown kind");
            let from = start.checked_add(from).context("a size is too large")?;
            let data = Reader::starting(data, from).bytes(size)?.to_vec();
            all.push(Thing { id, kind, data });
        }
        let mut scripts = Vec::new();
        for _ in 0..r.count()? {
            let file = i32::from_le_bytes(r.array()?);
            r.align(4);
            scripts.push((file, i64::from_le_bytes(r.array()?)));
        }
        let mut others = Vec::new();
        for _ in 0..r.count()? {
            let start = r.at;
            r.text()?;
            r.bytes(20)?;
            others.push((r.since(start).to_vec(), String::from_utf8(r.text()?.to_vec())?));
        }
        let after = r.at;
        // Kinds that are only referred to, and a text.
        let end = (HEADER + content).min(data.len());
        ensure!(after <= end, "the file ends too early");
        let after = data[after..end].to_vec();
        Ok(Self { before_kinds, kinds, all, scripts, others, after })
    }

    /// Nothing but the paths of other files.
    #[cfg(test)]
    pub fn only_others(paths: &[&str]) -> Self {
        let others = paths.iter().map(|p| (Vec::new(), p.to_string())).collect();
        Self { before_kinds: vec![], kinds: vec![], all: vec![], scripts: vec![], others, after: vec![] }
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = vec![0; HEADER];
        out.extend(&self.before_kinds);
        out.extend((self.kinds.len() as i32).to_le_bytes());
        out.extend(self.kinds.iter().flat_map(|k| &k.data));
        out.extend((self.all.len() as i32).to_le_bytes());
        let mut from = 0i64;
        for thing in &self.all {
            out.resize(out.len().next_multiple_of(4), 0);
            out.extend(thing.id.to_le_bytes());
            out.extend(from.to_le_bytes());
            out.extend((thing.data.len() as u32).to_le_bytes());
            out.extend((thing.kind as i32).to_le_bytes());
            from = (from + thing.data.len() as i64 + 15) & !15;
        }
        out.extend((self.scripts.len() as i32).to_le_bytes());
        for (file, id) in &self.scripts {
            out.extend(file.to_le_bytes());
            out.resize(out.len().next_multiple_of(4), 0);
            out.extend(id.to_le_bytes());
        }
        out.extend((self.others.len() as i32).to_le_bytes());
        for (before, path) in &self.others {
            out.extend(before);
            out.extend(path.bytes().chain([0]));
        }
        out.extend(&self.after);
        let content = out.len() - HEADER;
        out.resize(out.len().next_multiple_of(16), 0);
        let start = out.len();
        for thing in &self.all {
            out.resize(out.len().next_multiple_of(16), 0);
            out.extend(&thing.data);
        }
        out[8..12].copy_from_slice(&VERSION.to_be_bytes());
        out[20..24].copy_from_slice(&(content as u32).to_be_bytes());
        let size = out.len() as i64;
        out[24..32].copy_from_slice(&size.to_be_bytes());
        out[32..40].copy_from_slice(&(start as i64).to_be_bytes());
        out
    }

    /// The number by which things here refer to this other file.
    pub fn refer_to(&mut self, path: &str) -> i64 {
        let known = self.others.iter().position(|o| o.1.eq_ignore_ascii_case(path));
        let at = known.unwrap_or_else(|| {
            // An empty text, no id and the usual kind come before the path.
            self.others.push((vec![0; 21], path.to_string()));
            self.others.len() - 1
        });
        at as i64 + 1
    }

    /// The ids of the things of a class.
    pub fn of(&self, class: i32) -> Vec<i64> {
        self.all.iter().filter(|t| self.kinds[t.kind].class == class).map(|t| t.id).collect()
    }

    /// Leaves out all the others.
    pub fn keep(&mut self, ids: &BTreeSet<i64>) {
        self.all.retain(|t| ids.contains(&t.id));
    }

    /// Files of Unity have them in the order of their ids. The search still works for one that has not.
    fn find(&self, id: i64) -> Option<usize> {
        let at = self.all.binary_search_by_key(&id, |t| t.id).ok();
        at.or_else(|| self.all.iter().position(|t| t.id == id))
    }

    pub fn class(&self, id: i64) -> Option<i32> {
        self.find(id).map(|at| self.kinds[self.all[at].kind].class)
    }

    pub fn get(&self, id: i64) -> Result<Value> {
        let thing = &self.all[self.find(id).context("a thing is missing")?];
        value::read(&self.kinds[thing.kind].nodes, &mut Reader::new(&thing.data))
    }

    pub fn set(&mut self, id: i64, value: &Value) -> Result<()> {
        let at = self.find(id).context("a thing is missing")?;
        let thing = &mut self.all[at];
        let mut data = Vec::new();
        value::write(&self.kinds[thing.kind].nodes, value, &mut data)?;
        thing.data = data;
        Ok(())
    }

    /// A new thing of the same kind as one that is there. Unity searches them in the order of their ids.
    pub fn add(&mut self, like: i64, id: i64, value: &Value) -> Result<()> {
        let kind = self.all[self.find(like).context("a thing is missing")?].kind;
        self.insert(kind, id, value)
    }

    /// The same with one of another file, whose kind may not be known here yet.
    pub fn add_from(&mut self, other: &Self, like: i64, id: i64, value: &Value) -> Result<()> {
        let kind = other.all[other.find(like).context("a thing is missing")?].kind;
        let kind = self.learn(other, &other.kinds[kind])?;
        self.insert(kind, id, value)
    }

    fn learn(&mut self, other: &Self, kind: &Kind) -> Result<usize> {
        let known = self.kinds.iter().position(|k| k.class == kind.class && k.hashes() == kind.hashes());
        if let Some(known) = known {
            return Ok(known);
        }
        ensure!(kind.data.ends_with(&[0; 4]), "a kind that needs others");
        let mut data = kind.data.clone();
        if let Some(script) = kind.script() {
            let (file, id) = *other.scripts.get(script).context("a script is missing")?;
            let script = (self.same_file(other, file.into())? as i32, id);
            let at = self.scripts.iter().position(|s| *s == script).unwrap_or_else(|| {
                self.scripts.push(script);
                self.scripts.len() - 1
            });
            data[KIND_SCRIPT..KIND_SCRIPT + 2].copy_from_slice(&i16::try_from(at)?.to_le_bytes());
        }
        self.kinds.push(Kind { class: kind.class, nodes: kind.nodes.clone(), data });
        Ok(self.kinds.len() - 1)
    }

    /// The number here of a file that the other one knows by this number.
    pub fn same_file(&mut self, other: &Self, file: i64) -> Result<i64> {
        let known = usize::try_from(file - 1).ok().and_then(|at| other.others.get(at));
        Ok(self.refer_to(&known.context("a file is missing")?.1))
    }

    fn insert(&mut self, kind: usize, id: i64, value: &Value) -> Result<()> {
        ensure!(self.class(id).is_none(), "two things with the same id");
        let mut data = Vec::new();
        value::write(&self.kinds[kind].nodes, value, &mut data)?;
        let at = self.all.iter().position(|t| t.id > id).unwrap_or(self.all.len());
        self.all.insert(at, Thing { id, kind, data });
        Ok(())
    }

    pub fn change(&mut self, id: i64, f: impl FnOnce(&mut Value) -> Result<()>) -> Result<()> {
        let mut value = self.get(id)?;
        f(&mut value)?;
        self.set(id, &value)
    }
}
