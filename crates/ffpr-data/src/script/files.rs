//! Script discovery for one title: disk `sc_*.json` files plus base64 `map[].script[].inline`
//! entries.
//!
//! Corresponds to `src/data/script/files.ts` (`docs/migration-plan.md` §6 M2b). Results retain
//! duplicate names and source locations; no game data is written.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;
use thiserror::Error;

use crate::export::csv::is_js_whitespace;
use crate::export::{ManifestError, verify_game_export};
use crate::shared::Env;

/// Origin of a discovered script JSON document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptSource {
    Disk,
    Inline,
}

/// Compact shared raw JSON document stored as validated JSON text behind an [`Arc`].
///
/// Storing validated [`RawValue`] text instead of an expanded [`serde_json::Value`] tree avoids
/// ~20x heap expansion (with `preserve_order` `IndexMap`s and repeated key strings) across
/// thousands of script files while serializing identically to the underlying JSON value.
#[derive(Clone)]
pub struct ScriptJson(Arc<RawValue>);

impl ScriptJson {
    /// Validates and wraps a JSON document string.
    pub fn parse(source: &str) -> Result<Self, serde_json::Error> {
        let raw: Box<RawValue> = serde_json::from_str(source)?;
        Ok(Self(Arc::from(raw)))
    }

    /// Returns the validated raw JSON text.
    pub fn as_str(&self) -> &str {
        self.0.get()
    }

    /// Materializes this raw JSON text into a [`serde_json::Value`].
    pub fn to_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_str(self.0.get())
    }
}

impl fmt::Debug for ScriptJson {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, formatter)
    }
}

impl PartialEq for ScriptJson {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.0, &other.0) || self.0.get() == other.0.get() {
            return true;
        }
        match (self.to_value(), other.to_value()) {
            (Ok(left), Ok(right)) => left == right,
            _ => false,
        }
    }
}

impl Serialize for ScriptJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ScriptJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Ok(Self(Arc::from(raw)))
    }
}

impl From<Value> for ScriptJson {
    fn from(value: Value) -> Self {
        // `serde_json::Value` cannot contain non-finite floats or non-string map keys, so
        // serializing it to compact JSON text and wrapping it as `RawValue` is infallible.
        let encoded =
            serde_json::to_string(&value).expect("serde_json::Value always serializes to JSON");
        let raw = RawValue::from_string(encoded)
            .expect("serialized serde_json::Value is always a valid RawValue");
        Self(Arc::from(raw))
    }
}

/// One discovered raw script JSON file or inline `package.json` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptFile {
    pub name: String,
    /// File basename and JSON `Name` may differ; both resolve to the same script.
    pub aliases: Vec<String>,
    pub source: ScriptSource,
    pub location: String,
    pub value: ScriptJson,
}

/// All scripts discovered under one export root, plus case-insensitive alias lookup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptFileIndex {
    pub files: Vec<ScriptFile>,
    /// Keys are lower-case names; every same-named source is retained.
    pub by_name: IndexMap<String, Vec<ScriptFile>>,
}

/// Errors returned while discovering or decoding raw script files.
///
/// Chinese error messages match `src/data/script/files.ts` verbatim.
#[derive(Debug, Error)]
pub enum ScriptFileError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("读取脚本目录 {directory} 失败：{source}")]
    ReadDirectory {
        directory: String,
        #[source]
        source: io::Error,
    },
    #[error("读取{context}失败：{source}")]
    ReadFile {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("解析{context}的 JSON 失败：{source}")]
    ParseJson {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("地图包 {location} 格式错误：顶层必须是对象")]
    PackageNotObject { location: String },
    #[error("地图包 {location} 格式错误：map 必须是数组")]
    PackageMapNotArray { location: String },
    #[error("地图包 {location} 的 map[{map_index}] 格式错误")]
    PackageMapEntryInvalid { location: String, map_index: usize },
    #[error("地图包 {location} 的 {map_name}.script[{script_index}] 必须是对象")]
    PackageScriptNotObject {
        location: String,
        map_name: String,
        script_index: usize,
    },
    #[error("地图包 {location} 的 {map_name}.script[{script_index}].inline 必须是字符串")]
    PackageInlineNotString {
        location: String,
        map_name: String,
        script_index: usize,
    },
    #[error("内嵌脚本 {location} 的 inline 不是有效 base64")]
    InvalidBase64 { location: String },
}

/// Verifies `game`'s export directory and loads all disk and inline scripts beneath it.
pub fn load_scripts(game: &str, env: &Env) -> Result<ScriptFileIndex, ScriptFileError> {
    let verified = verify_game_export(game, env)?;
    load_scripts_from_root(Path::new(&verified.directory))
}

/// Discovers all disk `sc_*.json` scripts and inline `package.json` scripts under `files_root`.
pub fn load_scripts_from_root(
    files_root: impl AsRef<Path>,
) -> Result<ScriptFileIndex, ScriptFileError> {
    let files_root = files_root.as_ref();
    let map_root = files_root.join("Res").join("Map");
    let paths = collect_json_files(&map_root)?;
    let mut files = Vec::new();

    for path in paths {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if file_name.starts_with("sc_") {
            let location = portable_relative(files_root, &path);
            let name = file_name
                .strip_suffix(".json")
                .unwrap_or(&file_name)
                .to_owned();
            let context = format!("磁盘脚本 {location}");
            let value = read_script_json(&path, &context)?;
            files.push(ScriptFile {
                aliases: vec![name.clone()],
                name,
                source: ScriptSource::Disk,
                location,
                value,
            });
        } else if file_name == "package.json" && relative_component_count(&map_root, &path) == 2 {
            files.extend(read_package_scripts(&path, files_root)?);
        }
    }

    for file in &mut files {
        let resolved_name = script_name(&file.value, &file.name);
        if !file.aliases.contains(&resolved_name) {
            file.aliases.push(resolved_name.clone());
        }
        file.name = resolved_name;
    }

    files.sort_by(|left, right| locale_compare(&left.location, &right.location));

    let mut by_name: IndexMap<String, Vec<ScriptFile>> = IndexMap::new();
    for file in &files {
        for alias in &file.aliases {
            let key = alias.to_lowercase();
            let group = by_name.entry(key).or_default();
            if !group
                .iter()
                .any(|candidate| candidate.location == file.location)
            {
                group.push(file.clone());
            }
        }
    }

    Ok(ScriptFileIndex { files, by_name })
}

fn collect_json_files(directory: &Path) -> Result<Vec<PathBuf>, ScriptFileError> {
    let dir_str = directory.to_string_lossy().into_owned();
    let entries = fs::read_dir(directory).map_err(|source| ScriptFileError::ReadDirectory {
        directory: dir_str.clone(),
        source,
    })?;
    let mut collected = Vec::new();
    for entry_result in entries {
        let entry = entry_result.map_err(|source| ScriptFileError::ReadDirectory {
            directory: dir_str.clone(),
            source,
        })?;
        let file_type = entry
            .file_type()
            .map_err(|source| ScriptFileError::ReadDirectory {
                directory: dir_str.clone(),
                source,
            })?;
        let path = entry.path();
        if file_type.is_dir() {
            collected.extend(collect_json_files(&path)?);
        } else if file_type.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".json"))
        {
            collected.push(path);
        }
    }
    collected.sort_by(|left, right| left.to_string_lossy().cmp(&right.to_string_lossy()));
    Ok(collected)
}

fn read_package_scripts(
    path: &Path,
    files_root: &Path,
) -> Result<Vec<ScriptFile>, ScriptFileError> {
    let location = portable_relative(files_root, path);
    let value = read_json(path, &format!("地图包 {location}"))?;
    let Some(record) = value.as_object() else {
        return Err(ScriptFileError::PackageNotObject { location });
    };
    let map_entries = match record.get("map") {
        None => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => return Err(ScriptFileError::PackageMapNotArray { location }),
    };

    let mut files = Vec::new();
    for (map_index, map_entry) in map_entries.iter().enumerate() {
        let Some(map_obj) = map_entry.as_object() else {
            return Err(ScriptFileError::PackageMapEntryInvalid {
                location,
                map_index,
            });
        };
        let scripts = match map_obj.get("script") {
            None => &[][..],
            Some(Value::Array(items)) => items.as_slice(),
            Some(_) => {
                return Err(ScriptFileError::PackageMapEntryInvalid {
                    location,
                    map_index,
                });
            }
        };
        let map_name = map_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("map[{map_index}]"));

        for (script_index, script) in scripts.iter().enumerate() {
            let Some(script_obj) = script.as_object() else {
                return Err(ScriptFileError::PackageScriptNotObject {
                    location,
                    map_name,
                    script_index,
                });
            };
            let inline = match script_obj.get("inline") {
                None | Some(Value::Null) => continue,
                Some(Value::String(text)) if text.is_empty() => continue,
                Some(Value::String(text)) => text.as_str(),
                Some(_) => {
                    return Err(ScriptFileError::PackageInlineNotString {
                        location,
                        map_name,
                        script_index,
                    });
                }
            };
            let name = script_obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("inline_{map_index}_{script_index}"));
            let script_location = format!("{location}:{map_name}:{name}");
            let decoded = decode_base64(inline, &script_location)?;
            let parsed = parse_script_json(&decoded, &format!("内嵌脚本 {script_location}"))?;
            files.push(ScriptFile {
                aliases: vec![name.clone()],
                name,
                source: ScriptSource::Inline,
                location: script_location,
                value: parsed,
            });
        }
    }

    Ok(files)
}

fn decode_base64(value: &str, location: &str) -> Result<String, ScriptFileError> {
    let mut compact = Vec::with_capacity(value.len());
    for ch in value.chars() {
        if is_js_whitespace(ch) {
            continue;
        }
        if !ch.is_ascii() {
            return Err(ScriptFileError::InvalidBase64 {
                location: location.to_owned(),
            });
        }
        compact.push(ch as u8);
    }
    let (chunks, remainder) = compact.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(ScriptFileError::InvalidBase64 {
            location: location.to_owned(),
        });
    }

    let mut output = Vec::with_capacity(chunks.len() * 3);
    let chunk_count = chunks.len();
    for (chunk_index, chunk) in chunks.iter().enumerate() {
        let is_last = chunk_index + 1 == chunk_count;
        let (Some(a), Some(b)) = (base64_sextet(chunk[0]), base64_sextet(chunk[1])) else {
            return Err(ScriptFileError::InvalidBase64 {
                location: location.to_owned(),
            });
        };
        if is_last && chunk[2] == b'=' && chunk[3] == b'=' {
            output.push((a << 2) | (b >> 4));
        } else if is_last && chunk[3] == b'=' {
            let Some(c) = base64_sextet(chunk[2]) else {
                return Err(ScriptFileError::InvalidBase64 {
                    location: location.to_owned(),
                });
            };
            output.push((a << 2) | (b >> 4));
            output.push((b << 4) | (c >> 2));
        } else {
            let (Some(c), Some(d)) = (base64_sextet(chunk[2]), base64_sextet(chunk[3])) else {
                return Err(ScriptFileError::InvalidBase64 {
                    location: location.to_owned(),
                });
            };
            output.push((a << 2) | (b >> 4));
            output.push((b << 4) | (c >> 2));
            output.push((c << 6) | d);
        }
    }

    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn base64_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn read_json(path: &Path, context: &str) -> Result<Value, ScriptFileError> {
    let source = fs::read_to_string(path).map_err(|source| ScriptFileError::ReadFile {
        context: context.to_owned(),
        source,
    })?;
    parse_json(&source, context)
}

fn parse_json(source: &str, context: &str) -> Result<Value, ScriptFileError> {
    serde_json::from_str(source).map_err(|source| ScriptFileError::ParseJson {
        context: context.to_owned(),
        source,
    })
}

fn read_script_json(path: &Path, context: &str) -> Result<ScriptJson, ScriptFileError> {
    let source = fs::read_to_string(path).map_err(|source| ScriptFileError::ReadFile {
        context: context.to_owned(),
        source,
    })?;
    parse_script_json(&source, context)
}

fn parse_script_json(source: &str, context: &str) -> Result<ScriptJson, ScriptFileError> {
    ScriptJson::parse(source).map_err(|source| ScriptFileError::ParseJson {
        context: context.to_owned(),
        source,
    })
}

struct OptionalStringField(Option<String>);

impl<'de> Deserialize<'de> for OptionalStringField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OptionalStringVisitor;

        impl<'de> Visitor<'de> for OptionalStringVisitor {
            type Value = Option<String>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Some(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Some(value))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer
            .deserialize_any(OptionalStringVisitor)
            .map(Self)
    }
}

struct TopLevelScriptName(Option<String>);

impl<'de> Deserialize<'de> for TopLevelScriptName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TopLevelVisitor;

        impl<'de> Visitor<'de> for TopLevelVisitor {
            type Value = Option<String>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut found = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "Name" {
                        found = map.next_value::<OptionalStringField>()?.0;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(found)
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer.deserialize_any(TopLevelVisitor).map(Self)
    }
}

fn script_name(value: &ScriptJson, fallback: &str) -> String {
    serde_json::from_str::<TopLevelScriptName>(value.as_str())
        .ok()
        .and_then(|parsed| parsed.0)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn portable_relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn relative_component_count(root: &Path, path: &Path) -> usize {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .filter(|component| matches!(component, Component::Normal(_)))
        .count()
}

/// Primary collation order for printable ASCII under `en-US` UCA (`String.prototype.localeCompare`).
const ASCII_PRIMARY_ORDER: &[u8] =
    b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

const fn build_primary_table() -> [u16; 128] {
    let mut table = [0u16; 128];
    let mut i = 0;
    while i < ASCII_PRIMARY_ORDER.len() {
        let byte = ASCII_PRIMARY_ORDER[i];
        let weight = (i as u16) + 1;
        table[byte as usize] = weight;
        if byte >= b'a' && byte <= b'z' {
            table[(byte - b'a' + b'A') as usize] = weight;
        }
        i += 1;
    }
    table
}

const ASCII_PRIMARY_WEIGHT: [u16; 128] = build_primary_table();

fn char_primary_weight(ch: char) -> u32 {
    let code = ch as u32;
    if code < 128 {
        u32::from(ASCII_PRIMARY_WEIGHT[code as usize])
    } else {
        1_000 + code
    }
}

/// Compares two strings matching ECMAScript `en-US` `String.prototype.localeCompare` for ASCII
/// script locations, flag keys, and mnemonic/SysCall names.
pub(crate) fn locale_compare(left: &str, right: &str) -> Ordering {
    let mut left_chars = left.chars();
    let mut right_chars = right.chars();
    loop {
        match (left_chars.next(), right_chars.next()) {
            (Some(a), Some(b)) => {
                let cmp = char_primary_weight(a).cmp(&char_primary_weight(b));
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => break,
        }
    }
    for (a, b) in left.chars().zip(right.chars()) {
        if a != b {
            let a_upper = a.is_ascii_uppercase();
            let b_upper = b.is_ascii_uppercase();
            if a_upper != b_upper {
                return a_upper.cmp(&b_upper);
            }
            return a.cmp(&b);
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::{
        ScriptJson, ScriptSource, decode_base64, load_scripts, locale_compare, script_name,
    };
    use crate::script::test_support::fixtures_dir;
    use crate::shared::Env;

    #[test]
    fn script_json_preserves_semantics_across_whitespace_and_value_conversion() {
        let pretty = ScriptJson::parse("  {\n  \"b\": 1,\n  \"Name\": \"sc_demo\"\n}\n")
            .expect("valid pretty JSON");
        let compact = ScriptJson::from(serde_json::json!({ "Name": "sc_demo", "b": 1 }));
        assert_eq!(pretty, compact);
        assert_eq!(
            serde_json::to_value(&pretty).expect("to_value succeeds"),
            serde_json::json!({ "b": 1, "Name": "sc_demo" })
        );
        assert_eq!(script_name(&pretty, "fallback"), "sc_demo");
        assert_eq!(
            script_name(
                &ScriptJson::parse(r#"{"Name":""}"#).expect("empty name"),
                "fallback"
            ),
            "fallback"
        );
        assert_eq!(
            script_name(
                &ScriptJson::parse(r#"{"Name":123,"Other":[1,{"Name":"nested"}]}"#)
                    .expect("non-string name"),
                "fallback"
            ),
            "fallback"
        );
        assert_eq!(
            script_name(&ScriptJson::parse(r#"[1,2,3]"#).expect("array"), "fallback"),
            "fallback"
        );
        assert_eq!(
            script_name(
                &ScriptJson::parse(r#"{"Name":"first","Name":"second"}"#).expect("dup keys"),
                "fallback"
            ),
            "second"
        );
    }

    #[test]
    fn script_index_reads_disk_and_inline_json_and_keeps_duplicate_sources() {
        let env = Env::from_pairs([(
            "FFPR_GAME_EXPORT",
            fixtures_dir().to_string_lossy().into_owned(),
        )]);
        let index = load_scripts("ff1", &env).expect("fixture scripts should load");
        assert_eq!(index.files.len(), 3);
        assert_eq!(
            index
                .files
                .iter()
                .filter(|file| file.source == ScriptSource::Disk)
                .count(),
            2
        );
        assert_eq!(
            index
                .files
                .iter()
                .filter(|file| file.source == ScriptSource::Inline)
                .count(),
            1
        );
        assert_eq!(index.by_name.get("sc_spec_shared").map(Vec::len), Some(2));
        assert_eq!(
            index
                .by_name
                .get("sc_spec_inline")
                .and_then(|group| group.first())
                .map(|file| file.source),
            Some(ScriptSource::Inline)
        );
        assert!(!index.by_name.contains_key("sc_spec_asset_only"));
    }

    #[test]
    fn decode_base64_handles_whitespace_padding_and_rejects_malformed_input() {
        assert_eq!(
            decode_base64("eyJhIjoxfQ==", "loc").expect("valid == padded base64"),
            r#"{"a":1}"#
        );
        assert_eq!(
            decode_base64("  eyJh Ijox\nfQ== ", "loc").expect("valid whitespace base64"),
            r#"{"a":1}"#
        );
        assert_eq!(
            decode_base64("eyJhIjoxMn0=", "loc").expect("valid = padded base64"),
            r#"{"a":12}"#
        );
        assert!(decode_base64("abc", "loc").is_err());
        assert!(decode_base64("ab=c", "loc").is_err());
        assert!(decode_base64("****", "loc").is_err());
    }

    #[test]
    fn locale_compare_matches_en_us_uca_for_script_locations() {
        let mut items = vec![
            "Res/Map/Map_30590/Map_30590/sc_map_30590.json",
            "Res/Map/Map_30590/Map_30590_1/sc_map_30590_1.json",
            "Res/Map/Map_10010/package.json:Map_10010:sc_e_0001_7",
            "Res/Map/Map_10010/package.json:Map_10010_1:sc_e_0001_7",
        ];
        items.sort_by(|left, right| locale_compare(left, right));
        assert_eq!(
            items,
            vec![
                "Res/Map/Map_10010/package.json:Map_10010_1:sc_e_0001_7",
                "Res/Map/Map_10010/package.json:Map_10010:sc_e_0001_7",
                "Res/Map/Map_30590/Map_30590_1/sc_map_30590_1.json",
                "Res/Map/Map_30590/Map_30590/sc_map_30590.json",
            ]
        );
    }
}
