//! What a thing of the game consists of, read and written with the description its file brings along.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};

use crate::bundle::Reader;

/// The names the engine does not write into each file, with the place where each starts.
fn common_name(at: usize) -> Option<&'static str> {
    let mut start = 0;
    include_str!("../data/common_strings.txt").lines().find(|name| {
        let is_it = start == at;
        start += name.len() + 1;
        is_it
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    level: u8,
    kind: String,
    /// Every value read with it has the name too, so there is only one copy.
    pub name: Arc<str>,
    size: i32,
    is_aligned: bool,
    /// How many nodes there are below it.
    below: usize,
}

const NODE_SIZE: usize = 32;
const ALIGNED: i32 = 0x4000;

pub fn read_nodes(r: &mut Reader) -> Result<Vec<Node>> {
    let (count, names) = (r.count()?, r.count()?);
    let nodes = r.bytes(count * NODE_SIZE)?;
    let names = r.bytes(names)?;
    let name = |at: [u8; 4]| -> Result<String> {
        let at = u32::from_le_bytes(at);
        if at >> 31 == 1 {
            return Ok(common_name((at & 0x7fff_ffff) as usize).context("a name of the engine is not known")?.into());
        }
        Ok(String::from_utf8(Reader::starting(names, at as usize).text()?.to_vec())?)
    };
    let read = |n: &[u8]| {
        Ok(Node {
            level: n[2],
            kind: name([n[4], n[5], n[6], n[7]])?,
            name: name([n[8], n[9], n[10], n[11]])?.into(),
            size: i32::from_le_bytes([n[12], n[13], n[14], n[15]]),
            is_aligned: i32::from_le_bytes([n[20], n[21], n[22], n[23]]) & ALIGNED != 0,
            below: 0,
        })
    };
    let mut nodes: Vec<Node> = nodes.chunks(NODE_SIZE).map(read).collect::<Result<_>>()?;
    for at in 0..nodes.len() {
        nodes[at].below = nodes[at + 1..].iter().take_while(|n| n.level > nodes[at].level).count();
    }
    Ok(nodes)
}

/// The bytes of a number, as they are in the file. There are millions of them, so none has memory of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Number {
    size: u8,
    bytes: [u8; 8],
}

impl Number {
    fn new(from: &[u8]) -> Result<Self> {
        let mut bytes = [0; 8];
        bytes.get_mut(..from.len()).context("a number is too long")?.copy_from_slice(from);
        Ok(Self { size: from.len() as u8, bytes })
    }
}

impl Deref for Number {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.size.into()]
    }
}

impl DerefMut for Number {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.size.into()]
    }
}

impl<const N: usize> From<[u8; N]> for Number {
    fn from(from: [u8; N]) -> Self {
        const { assert!(N <= 8) }
        let mut bytes = [0; 8];
        bytes[..N].copy_from_slice(&from);
        Self { size: N as u8, bytes }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(Number),
    /// A text or a list of bytes.
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Fields(Vec<(Arc<str>, Value)>),
}

impl Value {
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Self::Fields(fields) => fields.iter().find(|f| *f.0 == *name).map(|f| &f.1),
            _ => None,
        }
    }

    pub fn field(&mut self, name: &str) -> Result<&mut Value> {
        let Self::Fields(fields) = self else { bail!("{name} is not there") };
        let found = fields.iter_mut().find(|f| *f.0 == *name);
        Ok(&mut found.with_context(|| format!("{name} is not there"))?.1)
    }

    pub fn list(&mut self) -> Result<&mut Vec<Value>> {
        match self {
            Self::List(list) => Ok(list),
            _ => bail!("not a list"),
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Bytes(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    pub fn whole(&self) -> Option<i64> {
        let Self::Number(b) = self else { return None };
        let sign = if b.last()? >> 7 == 1 { 0xff } else { 0 };
        let mut all = [sign; 8];
        all[..b.len()].copy_from_slice(b);
        Some(i64::from_le_bytes(all))
    }

    pub fn set_whole(&mut self, value: i64) -> Result<()> {
        let Self::Number(b) = self else { bail!("not a number") };
        let size = b.len();
        b.copy_from_slice(&value.to_le_bytes()[..size]);
        Ok(())
    }

    pub fn float(&self) -> Option<f32> {
        match self {
            Self::Number(b) => Some(f32::from_le_bytes((**b).try_into().ok()?)),
            _ => None,
        }
    }

    pub fn set_float(&mut self, value: f32) -> Result<()> {
        *self = Self::Number(value.to_le_bytes().into());
        Ok(())
    }

    pub fn set_text(&mut self, value: &str) {
        *self = Self::Bytes(value.as_bytes().to_vec());
    }
}

/// The nodes below the first one, each with its own.
fn children(nodes: &[Node]) -> impl Iterator<Item = &[Node]> {
    let mut rest = &nodes[1..];
    std::iter::from_fn(move || {
        let (one, others) = rest.split_at_checked(1 + rest.first()?.below)?;
        rest = others;
        Some(one)
    })
}

/// The part with the members if this is a list: a node of the kind `Array` with a size and a member.
fn members(nodes: &[Node]) -> Option<(&[Node], &[Node])> {
    let array = if nodes[0].kind == "Array" || nodes[0].kind == "TypelessData" {
        nodes
    } else {
        children(nodes).next().filter(|c| c[0].kind == "Array")?
    };
    Some((array, children(array).nth(1)?))
}

pub fn read(nodes: &[Node], r: &mut Reader) -> Result<Value> {
    let node = nodes.first().context("a thing without description")?;
    let value = if let Some((array, member)) = members(nodes) {
        let count = r.count()?;
        let value = if member.len() == 1 && member[0].size == 1 {
            Value::Bytes(r.bytes(count)?.to_vec())
        } else {
            Value::List((0..count).map(|_| read(member, r)).collect::<Result<_>>()?)
        };
        if array[0].is_aligned {
            r.align(4);
        }
        value
    } else if nodes.len() == 1 && node.size > 0 {
        Value::Number(Number::new(r.bytes(node.size as usize)?)?)
    } else {
        let field = |child: &[Node]| Ok((child[0].name.clone(), read(child, r)?));
        Value::Fields(children(nodes).map(field).collect::<Result<_>>()?)
    };
    if node.is_aligned {
        r.align(4);
    }
    Ok(value)
}

pub fn write(nodes: &[Node], value: &Value, out: &mut Vec<u8>) -> Result<()> {
    let node = nodes.first().context("a thing without description")?;
    let align = |out: &mut Vec<u8>| out.resize(out.len().next_multiple_of(4), 0);
    match (members(nodes), value) {
        (Some((array, _)), Value::Bytes(bytes)) => {
            out.extend((bytes.len() as i32).to_le_bytes());
            out.extend(bytes);
            if array[0].is_aligned {
                align(out);
            }
        }
        (Some((array, member)), Value::List(list)) => {
            out.extend((list.len() as i32).to_le_bytes());
            for one in list {
                write(member, one, out)?;
            }
            if array[0].is_aligned {
                align(out);
            }
        }
        (None, Value::Number(bytes)) => {
            ensure!(bytes.len() == node.size as usize, "{} has the wrong size", node.name);
            out.extend(&**bytes);
        }
        (None, Value::Fields(fields)) => {
            let mut fields = fields.iter();
            for child in children(nodes) {
                let field = fields.next().filter(|f| f.0 == child[0].name);
                write(child, &field.with_context(|| format!("{} is missing", child[0].name))?.1, out)?;
            }
        }
        _ => bail!("{} has the wrong kind", node.name),
    }
    if node.is_aligned {
        align(out);
    }
    Ok(())
}
