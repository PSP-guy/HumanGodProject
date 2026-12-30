//! The files the game keeps its things in: a `UnityFS` container with a few files in it.

use anyhow::{bail, ensure, Context, Result};

const SIGNATURE: &[u8] = b"UnityFS\0";
const VERSION: u32 = 8;
/// The list of the parts follows the header.
const LIST_FOLLOWS: u32 = 0x40;
const LIST_AT_END: u32 = 0x80;
/// The parts start at a multiple of 16.
const IS_PADDED: u32 = 0x200;
const COMPRESSION: u32 = 0x3f;
const MAX_SIZE: usize = 2 << 30;

pub struct File {
    pub name: String,
    flags: u32,
    pub data: Vec<u8>,
}

pub struct Bundle {
    /// The version of the engine and of the player, with their zeros.
    versions: Vec<u8>,
    pub files: Vec<File>,
}

pub struct Reader<'a> {
    data: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn starting(data: &'a [u8], at: usize) -> Self {
        Self { data, at }
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(count).context("a size is too large")?;
        let part = self.data.get(self.at..end).context("the file ends too early")?;
        self.at = end;
        Ok(part)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into()?)
    }

    /// Without its zero.
    pub fn text(&mut self) -> Result<&'a [u8]> {
        let rest = self.data.get(self.at..).unwrap_or_default();
        let length = rest.iter().position(|b| *b == 0).context("a text has no end")?;
        Ok(&self.bytes(length + 1)?[..length])
    }

    pub fn align(&mut self, step: usize) {
        self.at = self.at.next_multiple_of(step);
    }

    pub fn since(&self, start: usize) -> &'a [u8] {
        &self.data[start..self.at]
    }

    pub fn rest(&self) -> &'a [u8] {
        self.data.get(self.at..).unwrap_or_default()
    }

    /// A number of things that follow, each of which takes some room.
    pub fn count(&mut self) -> Result<usize> {
        let count = i32::from_le_bytes(self.array()?);
        ensure!(count >= 0 && count as usize <= self.data.len(), "a list is too long");
        Ok(count as usize)
    }
}

fn unpack(part: &[u8], size: usize, flags: u32) -> Result<Vec<u8>> {
    ensure!(size <= MAX_SIZE, "a part is too large");
    Ok(match flags & COMPRESSION {
        0 => part.to_vec(),
        2 | 3 => lz4_flex::block::decompress(part, size).context("a part is damaged")?,
        other => bail!("compression {other} is not known"),
    })
}

impl Bundle {
    pub fn read(data: &[u8]) -> Result<Self> {
        let r = &mut Reader::new(data);
        ensure!(r.bytes(SIGNATURE.len())? == SIGNATURE, "not a Unity file");
        let version = u32::from_be_bytes(r.array()?);
        ensure!((7..=VERSION).contains(&version), "version {version} is not known");
        let start = r.at;
        r.text()?;
        r.text()?;
        let versions = r.since(start).to_vec();
        let _size: [u8; 8] = r.array()?;
        let [packed, unpacked, flags]: [u32; 3] =
            [u32::from_be_bytes(r.array()?), u32::from_be_bytes(r.array()?), u32::from_be_bytes(r.array()?)];
        r.align(16);
        ensure!(flags & LIST_FOLLOWS != 0, "a file without directory");
        let list = if flags & LIST_AT_END != 0 {
            &data[data.len().checked_sub(packed as usize).context("the file ends too early")?..]
        } else {
            r.bytes(packed as usize)?
        };
        let list = unpack(list, unpacked as usize, flags)?;
        if flags & IS_PADDED != 0 {
            r.align(16);
        }

        let l = &mut Reader::new(&list);
        l.bytes(16)?;
        let mut all = Vec::new();
        for _ in 0..u32::from_be_bytes(l.array()?) {
            let (size, packed) = (u32::from_be_bytes(l.array()?), u32::from_be_bytes(l.array()?));
            let flags = u16::from_be_bytes(l.array()?);
            all.extend(unpack(r.bytes(packed as usize)?, size as usize, flags.into())?);
        }
        let mut files = Vec::new();
        for _ in 0..u32::from_be_bytes(l.array()?) {
            let (from, size) = (i64::from_be_bytes(l.array()?) as usize, i64::from_be_bytes(l.array()?) as usize);
            let flags = u32::from_be_bytes(l.array()?);
            let name = String::from_utf8(l.text()?.to_vec())?;
            let data = Reader::starting(&all, from).bytes(size)?.to_vec();
            files.push(File { name, flags, data });
        }
        Ok(Self { versions, files })
    }

    /// Without compression: the files are only for this computer, and opening them is what counts.
    pub fn write(&self) -> Vec<u8> {
        const BLOCK: usize = 64 << 20;
        let all: Vec<u8> = self.files.iter().flat_map(|f| f.data.iter().copied()).collect();
        let mut list = vec![0; 16];
        list.extend((all.chunks(BLOCK).len() as u32).to_be_bytes());
        for block in all.chunks(BLOCK) {
            list.extend((block.len() as u32).to_be_bytes().repeat(2));
            list.extend(0u16.to_be_bytes());
        }
        list.extend((self.files.len() as u32).to_be_bytes());
        let mut from = 0i64;
        for file in &self.files {
            list.extend(from.to_be_bytes());
            list.extend((file.data.len() as i64).to_be_bytes());
            list.extend(file.flags.to_be_bytes());
            list.extend(file.name.bytes().chain([0]));
            from += file.data.len() as i64;
        }

        let mut out = SIGNATURE.to_vec();
        out.extend(VERSION.to_be_bytes());
        out.extend(&self.versions);
        let size_at = out.len();
        out.extend(0i64.to_be_bytes());
        out.extend((list.len() as u32).to_be_bytes().repeat(2));
        out.extend((LIST_FOLLOWS | IS_PADDED).to_be_bytes());
        out.resize(out.len().next_multiple_of(16), 0);
        out.extend(list);
        out.resize(out.len().next_multiple_of(16), 0);
        out.extend(all);
        let size = out.len() as i64;
        out[size_at..size_at + 8].copy_from_slice(&size.to_be_bytes());
        out
    }

    /// The one with the things; the others are only their pictures and sounds.
    pub fn main(&mut self) -> Result<&mut File> {
        let is_main = |f: &&mut File| !f.name.ends_with(".resS") && !f.name.ends_with(".resource");
        self.files.iter_mut().find(is_main).context("a Unity file without content")
    }
}
