//! The data tables of the game: read, add rows, change rows, write.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::LazyLock;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use anyhow::{bail, ensure, Context, Result};
use rmpv::Value;
use serde_json::Value as Json;

/// The game uses the name of its company as the key.
const KEY: &[u8] = b"GentleManiac";
/// All languages share this name for their start value.
const TEXTS: &str = "Localization";
pub const LANGUAGES: [&str; 11] = [
    "ChineseSimplified",
    "ChineseTraditional",
    "English",
    "French",
    "German",
    "Japanese",
    "Portuguese",
    "Russian",
    "Spanish",
    "Thai",
    "ko-KR",
];

fn cipher_parts(table: &str) -> ([u8; 32], [u8; 16]) {
    let name = if LANGUAGES.contains(&table) { TEXTS } else { table };
    let (mut key, mut start) = ([0; 32], [0; 16]);
    key[..KEY.len()].copy_from_slice(KEY);
    let length = name.len().min(start.len());
    start[..length].copy_from_slice(&name.as_bytes()[..length]);
    (key, start)
}

/// A table as it is in the game: a header of 3 bytes, of which the last says whether it is compressed, then the rows.
pub struct Table {
    name: String,
    is_compressed: bool,
    pub rows: Vec<Value>,
}

impl Table {
    pub fn read(name: &str, data: &[u8]) -> Result<Self> {
        let (header, rest) = data.split_at_checked(3).context("a table is empty")?;
        ensure!(matches!(header, [0, 0, 0 | 1]), "the table {name} has an unknown header");
        let (key, start) = cipher_parts(name);
        let plain =
            cbc::Decryptor::<aes::Aes256>::new(&key.into(), &start.into()).decrypt_padded_vec_mut::<Pkcs7>(rest);
        let mut plain = plain.ok().with_context(|| format!("the table {name} cannot be read"))?;
        if header[2] == 1 {
            let mut all = Vec::new();
            flate2::read::DeflateDecoder::new(&plain[..]).read_to_end(&mut all)?;
            plain = all;
        }
        let (mut rest, mut rows) = (&plain[..], Vec::new());
        while !rest.is_empty() {
            rows.push(rmpv::decode::read_value(&mut rest)?);
        }
        Ok(Self { name: name.into(), is_compressed: header[2] == 1, rows })
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        let mut plain = Vec::new();
        for row in &self.rows {
            rmpv::encode::write_value(&mut plain, row)?;
        }
        if self.is_compressed {
            let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            packed.write_all(&plain)?;
            plain = packed.finish()?;
        }
        let (key, start) = cipher_parts(&self.name);
        let secret =
            cbc::Encryptor::<aes::Aes256>::new(&key.into(), &start.into()).encrypt_padded_vec_mut::<Pkcs7>(&plain);
        Ok([&[0, 0, self.is_compressed as u8][..], &secret].concat())
    }

    /// Fails if the game has other columns than this was made for.
    pub fn check(&self) -> Result<()> {
        let (Some(kind), Some(Value::Array(row))) = (kind(&self.name), self.rows.first()) else { return Ok(()) };
        // Some have more than the game reads.
        ensure!(row.len() >= kind.len(), "数据表 {} 的格式变了，需要等启动器更新", self.name);
        Ok(())
    }

    /// The rows in which all of these columns have these values.
    pub fn matching(&self, wanted: &serde_json::Map<String, Json>) -> Result<Vec<usize>> {
        ensure!(!wanted.is_empty(), "没有写要找哪一行");
        let mut found = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if fits(row, &self.name, wanted)? {
                found.push(i);
            }
        }
        Ok(found)
    }

    /// One cell of a row.
    pub fn cell(&mut self, row: usize, name: &str) -> Result<&mut Value> {
        let (at, _) = column(&self.name, name)?;
        let cells = match self.rows.get_mut(row) {
            Some(Value::Array(cells)) => cells,
            _ => bail!("数据表 {} 的内容和预期不同", self.name),
        };
        cells.get_mut(at).with_context(|| format!("数据表 {} 没有「{name}」这一列", self.name))
    }

    pub fn set(&mut self, row: usize, values: &serde_json::Map<String, Json>) -> Result<()> {
        set(&mut self.rows[row], &self.name, values)
    }
}

fn fits(row: &Value, table: &str, wanted: &serde_json::Map<String, Json>) -> Result<bool> {
    for (name, value) in wanted {
        let (at, inner) = column(table, name)?;
        let Some(cell) = row.as_array().and_then(|cells| cells.get(at)) else { return Ok(false) };
        let is_it = match (inner, value) {
            (Some((kind, false)), Json::Object(inner)) => fits(cell, kind, inner)?,
            _ => is_same(cell, value),
        };
        if !is_it {
            return Ok(false);
        }
    }
    Ok(true)
}

fn is_same(cell: &Value, value: &Json) -> bool {
    match value {
        Json::Number(n) => cell.as_i64().is_some_and(|c| n.as_i64() == Some(c)) || cell.as_f64() == n.as_f64(),
        Json::String(s) => cell.as_str() == Some(s),
        Json::Bool(b) => cell.as_bool() == Some(*b),
        Json::Null => cell.is_nil(),
        Json::Array(list) => {
            cell.as_array().is_some_and(|c| c.len() == list.len() && c.iter().zip(list).all(|(c, v)| is_same(c, v)))
        }
        _ => false,
    }
}

/// A column with rows of its own has their kind, and whether there is a list of them.
type Column = (&'static str, Option<(&'static str, bool)>);

/// `Code-Generator/build_table_schema.py` writes the file.
fn kind(name: &str) -> Option<&'static Vec<Column>> {
    static KINDS: LazyLock<HashMap<String, Vec<Column>>> = LazyLock::new(|| {
        let column = |text: &'static str| match text.split_once(':') {
            Some((name, kind)) => (name, Some((kind.trim_start_matches('*'), kind.starts_with('*')))),
            None => (text, None),
        };
        let line = |line: &'static str| {
            let mut words = line.split(' ');
            Some((words.next()?.to_ascii_lowercase(), words.map(column).collect()))
        };
        include_str!("../data/table_schema.txt").lines().filter_map(line).collect()
    });
    KINDS.get(&name.to_ascii_lowercase())
}

/// Where a column is. Tables without known names have numbers instead.
fn column(table: &str, name: &str) -> Result<(usize, Option<(&'static str, bool)>)> {
    if let Some(found) = kind(table).and_then(|k| k.iter().enumerate().find(|(_, c)| c.0 == name)) {
        return Ok((found.0, found.1 .1));
    }
    Ok((name.parse().ok().with_context(|| format!("数据表 {table} 没有「{name}」这一列"))?, None))
}

fn set(row: &mut Value, table: &str, values: &serde_json::Map<String, Json>) -> Result<()> {
    for (name, value) in values {
        let (at, inner) = column(table, name)?;
        let Value::Array(cells) = &mut *row else { bail!("数据表 {table} 的内容和预期不同") };
        let cell = cells.get_mut(at).with_context(|| format!("数据表 {table} 没有「{name}」这一列"))?;
        match (inner, value) {
            (Some((kind, false)), Json::Object(values)) => set(cell, kind, values)?,
            (Some((kind, true)), Json::Array(list)) => *cell = rows(cell, kind, list)?,
            (_, value) => *cell = convert(cell, value).with_context(|| format!("「{name}」的内容不对"))?,
        }
    }
    Ok(())
}

/// A new list of rows. What a row does not say comes from the old one at its place, or the last one.
fn rows(old: &Value, kind: &str, list: &[Json]) -> Result<Value> {
    let old = old.as_array().map(Vec::as_slice).unwrap_or_default();
    let row = |(i, values): (usize, &Json)| {
        let mut row = old.get(i).or(old.last()).context("这个列表原来是空的，不能修改")?.clone();
        set(&mut row, kind, values.as_object().context("列表里应该是一行一行的内容")?)?;
        Ok(row)
    };
    Ok(Value::Array(list.iter().enumerate().map(row).collect::<Result<_>>()?))
}

/// The game reads numbers with a point only where it has them already.
fn convert(old: &Value, new: &Json) -> Result<Value> {
    Ok(match (old, new) {
        (_, Json::Null) => Value::Nil,
        (Value::Boolean(_) | Value::Nil, Json::Bool(b)) => Value::Boolean(*b),
        (Value::String(_) | Value::Nil, Json::String(s)) => Value::from(s.as_str()),
        (Value::F32(_), Json::Number(n)) => Value::F32(n.as_f64().context("数字太大")? as f32),
        (Value::F64(_), Json::Number(n)) => Value::F64(n.as_f64().context("数字太大")?),
        (Value::Integer(_) | Value::Nil, Json::Number(n)) => Value::from(n.as_i64().context("应该是整数")?),
        (Value::Array(old), Json::Array(list)) => {
            let like = |i| old.get(i).or(old.last()).unwrap_or(&Value::Nil);
            Value::Array(list.iter().enumerate().map(|(i, v)| convert(like(i), v)).collect::<Result<_>>()?)
        }
        (Value::Nil, Json::Array(list)) if list.is_empty() => Value::Array(Vec::new()),
        _ => bail!("应该和原来是同一类内容"),
    })
}

/// Adds texts to a table of a language, or replaces them.
pub fn set_texts<'a>(table: &mut Table, texts: impl Iterator<Item = (&'a str, &'a str)>) -> Result<()> {
    let Some(Value::Map(all)) = table.rows.first_mut() else { bail!("the texts cannot be read") };
    let mut places: HashMap<String, usize> =
        all.iter().enumerate().filter_map(|(i, (key, _))| Some((key.as_str()?.to_string(), i))).collect();
    for (key, text) in texts {
        match places.get(key) {
            Some(at) => all[*at].1 = Value::from(text),
            None => {
                places.insert(key.to_string(), all.len());
                all.push((Value::from(key), Value::from(text)));
            }
        }
    }
    Ok(())
}

pub fn texts(table: &Table) -> impl Iterator<Item = (&str, &str)> {
    let all = table.rows.first().and_then(Value::as_map).map(Vec::as_slice).unwrap_or_default();
    all.iter().filter_map(|(key, text)| Some((key.as_str()?, text.as_str()?)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(v: Json) -> serde_json::Map<String, Json> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn rows_can_be_found_copied_and_changed() {
        let loads = Value::Array(vec!["Prefab_A".into(), "Model_A".into(), Value::Nil]);
        let row =
            Value::Array(vec![8.into(), 17.into(), Value::Nil, "Default".into(), Value::Nil, "N01".into(), loads]);
        let table = Table { name: "CharSkin".into(), is_compressed: true, rows: vec![row] };
        let mut table = Table::read("CharSkin", &table.write().unwrap()).unwrap();
        assert!(table.check().is_err(), "too few columns");
        assert_eq!(table.matching(&object(json!({"HeroSkinID": 8, "CharSkinNumbers": "N01"}))).unwrap(), [0]);
        assert!(table.matching(&object(json!({"HeroSkinID": 9}))).unwrap().is_empty());
        let inside = |icon: &str| object(json!({"SkinPrefabLoads": {"Addressable": icon}}));
        assert_eq!(
            (table.matching(&inside("Prefab_A")).unwrap().len(), table.matching(&inside("x")).unwrap().len()),
            (1, 0)
        );
        assert!(
            table.matching(&object(json!({"Nonsense": 9}))).is_err() && table.matching(&object(json!({}))).is_err()
        );
        table
            .set(0, &object(json!({"HeroSkinID": 60008, "SkinPrefabLoads": {"Icon": "New"}, "SkinTheme": null})))
            .unwrap();
        let row = table.rows[0].as_array().unwrap();
        assert_eq!((row[0].as_i64(), row[3].is_nil()), (Some(60008), true));
        assert_eq!(row[6].as_array().unwrap()[2].as_str(), Some("New"));
        assert_eq!(row[6].as_array().unwrap()[0].as_str(), Some("Prefab_A"));
        assert!(table.set(0, &object(json!({"HeroSkinID": "text"}))).is_err());
    }

    #[test]
    fn texts_are_added_and_replaced() {
        let map = Value::Map(vec![("a".into(), "1".into())]);
        let mut table = Table { name: "ChineseSimplified".into(), is_compressed: false, rows: vec![map] };
        set_texts(&mut table, [("a", "一"), ("b", "二"), ("b", "三")].into_iter()).unwrap();
        let table = Table::read("ChineseSimplified", &table.write().unwrap()).unwrap();
        assert_eq!(texts(&table).collect::<Vec<_>>(), [("a", "一"), ("b", "三")]);
    }
}
