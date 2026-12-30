//! Horizon Walker PS — Schema-Driven Rust DTO Code Generator (`hw-codegen`).
//!
//! Reads `packets_schema.json` (authoritative `[Key(n)]` wire order + 225 REST routes)
//! and `clr_wire_types.json` (authoritative exact C# CLR primitive/enum/generic types
//! extracted from `BepInEx/interop/*.dll`), and emits:
//!   - Named-field Rust structs for all keyed `GentleManiac.Networking` DTOs
//!   - Exact `MessagePack-CSharp` dense/sparse array `Serialize` & `Deserialize` impls
//!   - `REST_ROUTES` route contract table

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

const DEFAULT_PROTO_DIR: &str = r"C:\我的项目\地平线行者\Build\extracted\pc_protocol";
const DEFAULT_OUT_FILE: &str = r"Core-and-Server\hw-core\src\dto\generated.rs";

#[derive(Deserialize)]
struct PacketsSchema {
    #[serde(default)]
    packets: Vec<PacketDef>,
    #[serde(default)]
    rest_routes: Vec<RestRouteDef>,
}

#[derive(Deserialize)]
struct PacketDef {
    name: String,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    properties: Vec<PropDef>,
}

#[derive(Deserialize)]
struct PropDef {
    name: String,
    key: Option<usize>,
}

#[derive(Deserialize)]
struct RestRouteDef {
    packet: String,
    rest_api: String,
}

#[derive(Deserialize)]
struct ClrWireTypes {
    types: HashMap<String, Vec<ClrField>>,
}

#[derive(Deserialize)]
struct ClrField {
    name: String,
    #[serde(rename = "type")]
    clr_type: String,
}

#[derive(Debug, Clone)]
struct ResolvedField {
    key: usize,
    cs_name: String,
    rs_name: String,
    clr_type: String,
    rs_type: String,
}

fn to_snake_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let chars: Vec<char> = raw.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' || c == ' ' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            continue;
        }
        if c.is_ascii_uppercase() {
            let prev_lower_or_digit = i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
            if (prev_lower_or_digit || (i > 0 && chars[i - 1].is_ascii_uppercase() && next_lower))
                && !out.ends_with('_')
                && !out.is_empty()
            {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    let clean = out.trim_matches('_').to_string();
    let ident =
        if clean.is_empty() || clean.chars().next().unwrap().is_ascii_digit() { format!("f_{clean}") } else { clean };
    match ident.as_str() {
        "type" | "match" | "move" | "ref" | "self" | "Self" | "super" | "crate" | "in" | "loop" | "mod" | "pub"
        | "fn" | "struct" | "enum" | "trait" | "impl" | "where" | "as" | "use" | "let" | "mut" | "const" | "static"
        | "if" | "else" | "for" | "while" | "break" | "continue" | "return" | "async" | "await" | "dyn" | "box"
        | "try" | "macro" | "yield" | "final" | "override" | "abstract" => format!("r#{ident}"),
        _ => ident,
    }
}

fn sanitize_type_ident(raw: &str) -> String {
    let s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if s.is_empty() || s.chars().next().unwrap().is_ascii_digit() {
        format!("Dto_{s}")
    } else {
        s
    }
}

fn map_clr_type(clr: &str, known_dtos: &BTreeSet<String>) -> String {
    let t = clr.trim();
    if t.is_empty() {
        return "serde_json::Value".to_string();
    }
    // Enum:Foo(SByte) -> underlying integer type
    if let Some(rest) = t.strip_prefix("Enum:") {
        if let (Some(lp), Some(rp)) = (rest.rfind('('), rest.rfind(')')) {
            if rp > lp + 1 {
                return map_clr_type(&rest[lp + 1..rp], known_dtos);
            }
        }
        return "i32".to_string();
    }
    // Nullable<T>
    if let Some(inner) = t.strip_prefix("Nullable<").and_then(|s| s.strip_suffix('>')) {
        let mapped = map_clr_type(inner, known_dtos);
        if mapped.starts_with("Option<") {
            return mapped;
        }
        return format!("Option<{mapped}>");
    }
    // List<T> / HashSet<T> / T[]
    if let Some(inner) =
        t.strip_prefix("List<").or_else(|| t.strip_prefix("HashSet<")).and_then(|s| s.strip_suffix('>'))
    {
        let elem = map_clr_type(inner, known_dtos);
        return format!("Option<Vec<{elem}>>");
    }
    if let Some(inner) = t.strip_suffix("[]") {
        let elem = map_clr_type(inner, known_dtos);
        return format!("Option<Vec<{elem}>>");
    }
    // Dictionary<K,V>
    if let Some(inner) = t.strip_prefix("Dictionary<").and_then(|s| s.strip_suffix('>')) {
        if let Some((k_raw, v_raw)) = split_top_level_comma(inner) {
            let k = map_clr_type(k_raw, known_dtos);
            let v = map_clr_type(v_raw, known_dtos);
            if matches!(k.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "String") {
                return format!("Option<std::collections::BTreeMap<{k}, {v}>>");
            }
            if k == "Option<String>" {
                return format!("Option<std::collections::BTreeMap<String, {v}>>");
            }
        }
        return "serde_json::Value".to_string();
    }

    match t {
        "SByte" => "i8".to_string(),
        "Byte" => "u8".to_string(),
        "Int16" => "i16".to_string(),
        "UInt16" => "u16".to_string(),
        "Int32" => "i32".to_string(),
        "UInt32" => "u32".to_string(),
        "Int64" => "i64".to_string(),
        "UInt64" => "u64".to_string(),
        "Single" => "f32".to_string(),
        "Double" => "f64".to_string(),
        "Boolean" => "bool".to_string(),
        "String" => "Option<String>".to_string(),
        "DateTime" => "i64".to_string(),
        other => {
            let ident = sanitize_type_ident(other);
            if known_dtos.contains(&ident) {
                format!("Option<Box<{ident}>>")
            } else {
                "serde_json::Value".to_string()
            }
        }
    }
}

fn split_top_level_comma(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return Some((&s[..idx], &s[idx + 1..])),
            _ => {}
        }
    }
    None
}

fn lookup_clr_type(clr_fields: Option<&Vec<ClrField>>, prop_name: &str) -> String {
    let Some(list) = clr_fields else {
        return String::new();
    };
    let backing = format!("_{prop_name}_k__BackingField");
    for f in list {
        if f.name == prop_name || f.name == backing {
            return f.clr_type.clone();
        }
    }
    let low = prop_name.to_ascii_lowercase();
    for f in list {
        if f.name.to_ascii_lowercase() == low {
            return f.clr_type.clone();
        }
    }
    String::new()
}

fn generate(proto_dir: &Path, out_file: &Path) -> Result<()> {
    let ps_raw = fs::read_to_string(proto_dir.join("packets_schema.json"))
        .with_context(|| format!("failed to read packets_schema.json in {}", proto_dir.display()))?;
    let ct_raw = fs::read_to_string(proto_dir.join("clr_wire_types.json"))
        .with_context(|| format!("failed to read clr_wire_types.json in {}", proto_dir.display()))?;

    let ps: PacketsSchema = serde_json::from_str(&ps_raw)?;
    let ct: ClrWireTypes = serde_json::from_str(&ct_raw)?;

    // Collect all unique keyed DTOs (deduplicated by sanitized Rust struct name)
    let mut keyed_packets: BTreeMap<String, &PacketDef> = BTreeMap::new();
    for p in &ps.packets {
        if p.properties.iter().any(|pr| pr.key.is_some()) {
            let ident = sanitize_type_ident(&p.name);
            keyed_packets.entry(ident).or_insert(p);
        }
    }
    let known_dtos: BTreeSet<String> = keyed_packets.keys().cloned().collect();

    let mut code = String::with_capacity(512 * 1024);
    writeln!(
        code,
        "//! AUTO-GENERATED by `hw-codegen` from `packets_schema.json` + `clr_wire_types.json`.\n\
         //! DO NOT EDIT BY HAND — re-run `cargo run -p hw-codegen` whenever the game updates.\n\
         //!\n\
         //! Total generated keyed DTOs: {}\n\
         //! Total REST routes: {}\n\
         \n\
         #![allow(dead_code, clippy::all, non_camel_case_types)]\n\
         \n\
         use serde::de::{{self, Deserialize, Deserializer, SeqAccess, Visitor}};\n\
         use serde::ser::{{Serialize, SerializeSeq, Serializer}};\n\
         use std::fmt;\n",
        keyed_packets.len(),
        ps.rest_routes.len()
    )?;

    let mut total_fields = 0usize;
    for (struct_name, pkt) in &keyed_packets {
        let clr_fields = ct.types.get(&pkt.name);
        let mut by_key: BTreeMap<usize, ResolvedField> = BTreeMap::new();
        let mut used_rs_names: BTreeSet<String> = BTreeSet::new();

        // Inherit [Key(0)] Result: Option<Box<ResponseResult>> for all Response* DTOs whose properties start at key >= 1
        let min_key = pkt.properties.iter().filter_map(|p| p.key).min().unwrap_or(0);
        if pkt.name.starts_with("Response") && pkt.name != "ResponsePktBase" && min_key >= 1 {
            used_rs_names.insert("result".to_string());
            by_key.insert(
                0,
                ResolvedField {
                    key: 0,
                    cs_name: "Result (ResponsePktBase)".to_string(),
                    rs_name: "result".to_string(),
                    clr_type: "ResponseResult".to_string(),
                    rs_type: "Option<Box<ResponseResult>>".to_string(),
                },
            );
        }

        for prop in &pkt.properties {
            let Some(k) = prop.key else { continue };
            let mut rs_name = to_snake_case(&prop.name);
            if used_rs_names.contains(&rs_name) {
                rs_name = format!("{rs_name}_{k}");
            }
            used_rs_names.insert(rs_name.clone());
            let clr_t = lookup_clr_type(clr_fields, &prop.name);
            let rs_t = map_clr_type(&clr_t, &known_dtos);
            by_key.insert(
                k,
                ResolvedField {
                    key: k,
                    cs_name: prop.name.clone(),
                    rs_name,
                    clr_type: if clr_t.is_empty() { "unknown".to_string() } else { clr_t },
                    rs_type: rs_t,
                },
            );
        }

        let max_key = *by_key.keys().max().unwrap_or(&0);
        let wire_len = max_key + 1;
        total_fields += by_key.len();

        // Struct definition
        writeln!(code, "/// C# `{}.{}` (wire array length: {})", pkt.namespace, pkt.name, wire_len)?;
        writeln!(code, "#[derive(Debug, Clone, Default, PartialEq)]")?;
        writeln!(code, "pub struct {struct_name} {{")?;
        for f in by_key.values() {
            writeln!(code, "    /// [Key({})] {} ({})", f.key, f.cs_name, f.clr_type)?;
            writeln!(code, "    pub {}: {},", f.rs_name, f.rs_type)?;
        }
        writeln!(code, "}}\n")?;

        // Exact dense/sparse MessagePack Array Serialize impl
        writeln!(code, "impl Serialize for {struct_name} {{")?;
        writeln!(code, "    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {{")?;
        writeln!(code, "        let mut seq = serializer.serialize_seq(Some({wire_len}))?;")?;
        for idx in 0..wire_len {
            if let Some(f) = by_key.get(&idx) {
                writeln!(code, "        seq.serialize_element(&self.{})?;", f.rs_name)?;
            } else {
                writeln!(code, "        seq.serialize_element(&Option::<()>::None)?;")?;
            }
        }
        writeln!(code, "        seq.end()")?;
        writeln!(code, "    }}")?;
        writeln!(code, "}}\n")?;

        // Exact dense/sparse MessagePack Array Deserialize impl
        writeln!(code, "impl<'de> Deserialize<'de> for {struct_name} {{")?;
        writeln!(code, "    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {{")?;
        writeln!(code, "        struct V;")?;
        writeln!(code, "        impl<'de> Visitor<'de> for V {{")?;
        writeln!(code, "            type Value = {struct_name};")?;
        writeln!(code, "            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {{")?;
        writeln!(code, "                write!(f, \"MessagePack array for {struct_name}\")")?;
        writeln!(code, "            }}")?;
        writeln!(
            code,
            "            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {{"
        )?;
        writeln!(code, "                let mut out = {struct_name}::default();")?;
        for idx in 0..wire_len {
            if let Some(f) = by_key.get(&idx) {
                writeln!(
                    code,
                    "                if let Some(v) = seq.next_element()? {{ out.{} = v; }} else {{ return Ok(out); }}",
                    f.rs_name
                )?;
            } else {
                writeln!(
                    code,
                    "                if seq.next_element::<de::IgnoredAny>()?.is_none() {{ return Ok(out); }}"
                )?;
            }
        }
        writeln!(code, "                while seq.next_element::<de::IgnoredAny>()?.is_some() {{}}")?;
        writeln!(code, "                Ok(out)")?;
        writeln!(code, "            }}")?;
        writeln!(code, "        }}")?;
        writeln!(code, "        deserializer.deserialize_seq(V)")?;
        writeln!(code, "    }}")?;
        writeln!(code, "}}\n")?;
    }

    // Emit REST_ROUTES table
    writeln!(
        code,
        "/// All {} REST routes extracted from `packets_schema.json` (`(rest_api, request_packet)`).",
        ps.rest_routes.len()
    )?;
    writeln!(code, "pub const REST_ROUTES: &[(&str, &str)] = &[")?;
    for r in &ps.rest_routes {
        writeln!(code, "    ({:?}, {:?}),", r.rest_api, r.packet)?;
    }
    writeln!(code, "];")?;

    if let Some(parent) = out_file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_file, code.as_bytes())?;
    println!(
        "[hw-codegen] Generated {} keyed DTO structs ({} fields) + {} REST routes -> {} ({:.1} KB)",
        keyed_packets.len(),
        total_fields,
        ps.rest_routes.len(),
        out_file.display(),
        code.len() as f64 / 1024.0
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    let proto_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_PROTO_DIR));
    let out_file = args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_OUT_FILE));
    generate(&proto_dir, &out_file)
}
