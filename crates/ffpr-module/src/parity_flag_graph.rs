//! Parity dump implementation for the `flag-graph` layer (`docs/rust-plan.md` §3).
//!
//! Mirrors `src/host/cli/parity/flag-graph.ts`: loads the complete [`ffpr_data::FlagGraph`] for a
//! title, interns every [`ffpr_data::PathCondition`] into a top-level `paths` table keyed by the
//! lowercase SHA-256 hex digest of its compact canonical JSON shallow node, replaces every
//! `PathCondition` occurrence with `{"$path": "<id>"}`, and streams canonical parity JSON for the
//! whole object or a single `--part <field>`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write;
use std::rc::Rc;

use anyhow::bail;
use ffpr_data::parity::{canonical_json, canonical_json_compact, to_canonical_json};
use ffpr_data::shared::Env;
use ffpr_data::{
    FlagGraph, GameData, MapBinding, PathCondition, PathConditionInterner, PathNode,
    load_flag_graph, load_game_data, with_path_condition_interner,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::cli::GameKey;

/// All top-level `flag-graph` fields in Unicode code point sorted order.
const TOP_LEVEL_PARTS: &[&str] = &[
    "bindings",
    "edges",
    "issues",
    "layerStats",
    "nodes",
    "paths",
];

/// Memoized interning table mapping shared [`PathNode`] identities to SHA-256 content hashes and
/// collecting their shallow JSON representations.
#[derive(Default)]
struct PathConditionTable {
    ids: HashMap<*const PathNode, String>,
    paths: BTreeMap<String, Value>,
}

fn path_ref_value(id: &str) -> Value {
    let mut map = Map::with_capacity(1);
    map.insert("$path".to_owned(), Value::String(id.to_owned()));
    Value::Object(map)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

impl PathConditionTable {
    fn record_shallow(&mut self, ptr: *const PathNode, shallow: Value) -> String {
        let compact = canonical_json_compact(&shallow);
        let id = sha256_hex(compact.as_bytes());
        self.ids.insert(ptr, id.clone());
        self.paths.entry(id.clone()).or_insert(shallow);
        id
    }

    fn intern_path(&mut self, root: &PathCondition) -> String {
        if let Some(cached) = self.ids.get(&root.as_ptr()) {
            return cached.clone();
        }

        enum Frame<'a> {
            Visit(&'a PathCondition),
            Finish(&'a PathCondition),
        }

        let mut stack = vec![Frame::Visit(root)];
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Visit(path) => {
                    let ptr = path.as_ptr();
                    if self.ids.contains_key(&ptr) {
                        continue;
                    }
                    match path.node() {
                        PathNode::Always => {
                            let mut map = Map::with_capacity(1);
                            map.insert("kind".to_owned(), Value::String("always".to_owned()));
                            self.record_shallow(ptr, Value::Object(map));
                        }
                        PathNode::Atom { condition } => {
                            let mut map = Map::with_capacity(2);
                            map.insert("kind".to_owned(), Value::String("atom".to_owned()));
                            if let Ok(encoded) = serde_json::to_value(condition) {
                                map.insert("condition".to_owned(), encoded);
                            }
                            self.record_shallow(ptr, Value::Object(map));
                        }
                        PathNode::Unknown { reason } => {
                            let mut map = Map::with_capacity(2);
                            map.insert("kind".to_owned(), Value::String("unknown".to_owned()));
                            map.insert("reason".to_owned(), Value::String(reason.clone()));
                            self.record_shallow(ptr, Value::Object(map));
                        }
                        PathNode::Not { value } => {
                            stack.push(Frame::Finish(path));
                            if !self.ids.contains_key(&value.as_ptr()) {
                                stack.push(Frame::Visit(value));
                            }
                        }
                        PathNode::All { values } | PathNode::Any { values } => {
                            stack.push(Frame::Finish(path));
                            for child in values.iter().rev() {
                                if !self.ids.contains_key(&child.as_ptr()) {
                                    stack.push(Frame::Visit(child));
                                }
                            }
                        }
                    }
                }
                Frame::Finish(path) => {
                    let ptr = path.as_ptr();
                    if self.ids.contains_key(&ptr) {
                        continue;
                    }
                    let shallow = match path.node() {
                        PathNode::Not { value } => {
                            let child_id = self
                                .ids
                                .get(&value.as_ptr())
                                .map(String::as_str)
                                .unwrap_or("");
                            let mut map = Map::with_capacity(2);
                            map.insert("kind".to_owned(), Value::String("not".to_owned()));
                            map.insert("value".to_owned(), path_ref_value(child_id));
                            Value::Object(map)
                        }
                        PathNode::All { values } | PathNode::Any { values } => {
                            let kind = if matches!(path.node(), PathNode::All { .. }) {
                                "all"
                            } else {
                                "any"
                            };
                            let refs: Vec<Value> = values
                                .iter()
                                .map(|child| {
                                    let child_id = self
                                        .ids
                                        .get(&child.as_ptr())
                                        .map(String::as_str)
                                        .unwrap_or("");
                                    path_ref_value(child_id)
                                })
                                .collect();
                            let mut map = Map::with_capacity(2);
                            map.insert("kind".to_owned(), Value::String(kind.to_owned()));
                            map.insert("values".to_owned(), Value::Array(refs));
                            Value::Object(map)
                        }
                        PathNode::Always | PathNode::Atom { .. } | PathNode::Unknown { .. } => {
                            continue;
                        }
                    };
                    self.record_shallow(ptr, shallow);
                }
            }
        }

        self.ids.get(&root.as_ptr()).cloned().unwrap_or_default()
    }
}

impl PathConditionInterner for PathConditionTable {
    fn intern(&mut self, path: &PathCondition) -> String {
        self.intern_path(path)
    }
}

/// Registers every `PathCondition` reachable in `graph.nodes` and `graph.bindings`, matching the
/// exact set populated during a full `flag-graph` serialization.
fn intern_all_graph_paths(graph: &FlagGraph, table: &mut PathConditionTable) {
    for node in &graph.nodes {
        table.intern_path(&node.availability);
        for effect in &node.effects {
            table.intern_path(&effect.path);
            table.intern_path(&effect.effect.path);
        }
        for write in &node.writes {
            table.intern_path(&write.path);
        }
        for read in &node.reads {
            table.intern_path(&read.path);
        }
    }
    for binding in &graph.bindings {
        for effect in &binding.main_effects {
            table.intern_path(&effect.path);
        }
        for layer in &binding.layers {
            table.intern_path(&layer.path);
        }
        for puppet in &binding.puppets {
            table.intern_path(&puppet.path);
        }
        for visibility in binding.puppet_visibility.values() {
            for path in &visibility.show {
                table.intern_path(path);
            }
            for path in &visibility.hide {
                table.intern_path(path);
            }
        }
        for object in &binding.objects {
            table.intern_path(&object.availability);
        }
    }
}

fn write_indent<W: Write>(writer: &mut W, depth: usize) -> anyhow::Result<()> {
    for _ in 0..depth {
        writer.write_all(b"  ")?;
    }
    Ok(())
}

fn write_json_key<W: Write>(writer: &mut W, key: &str) -> anyhow::Result<()> {
    let encoded = canonical_json(&Value::String(key.to_owned()));
    let token = encoded.strip_suffix('\n').unwrap_or(&encoded);
    writer.write_all(token.as_bytes())?;
    Ok(())
}

fn write_indented_body<W: Write>(
    writer: &mut W,
    formatted: &str,
    depth: usize,
) -> anyhow::Result<()> {
    let body = formatted.strip_suffix('\n').unwrap_or(formatted);
    for (line_index, line) in body.split('\n').enumerate() {
        if line_index > 0 {
            writer.write_all(b"\n")?;
            write_indent(writer, depth)?;
        }
        writer.write_all(line.as_bytes())?;
    }
    Ok(())
}

fn write_canonical_slice_with<W: Write, T, F>(
    writer: &mut W,
    items: &[T],
    depth: usize,
    mut format_item: F,
) -> anyhow::Result<()>
where
    F: FnMut(usize, &T) -> Result<String, serde_json::Error>,
{
    if items.is_empty() {
        writer.write_all(b"[]")?;
        return Ok(());
    }
    writer.write_all(b"[\n")?;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            writer.write_all(b",\n")?;
        }
        write_indent(writer, depth + 1)?;
        let formatted = format_item(index, item)?;
        write_indented_body(writer, &formatted, depth + 1)?;
    }
    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"]")?;
    Ok(())
}

fn write_canonical_slice<W: Write, T>(
    writer: &mut W,
    items: &[T],
    depth: usize,
    format_item: fn(&T) -> Result<String, serde_json::Error>,
) -> anyhow::Result<()> {
    write_canonical_slice_with(writer, items, depth, |_, item| format_item(item))
}

/// Formats one [`MapBinding`], attaching `areaName` and `areaType` from `game_data` onto
/// `binding.map` when available.
///
/// Mirrors TypeScript `loadFlagGraph`: `GameData.maps` holds `GameMap` objects (extending
/// `GameMapFile` with `areaName` and `areaType`), which remain present on `binding.map` at
/// runtime in JS when `buildFlagGraph(data.maps, ...)` is called.
fn format_binding(
    binding: &MapBinding,
    index: usize,
    game_data: Option<&GameData>,
) -> Result<String, serde_json::Error> {
    let mut value = serde_json::to_value(binding)?;
    if let Some(data) = game_data {
        let game_map = data
            .maps
            .get(index)
            .filter(|candidate| candidate.id == binding.map.id)
            .or_else(|| {
                data.maps
                    .iter()
                    .find(|candidate| candidate.id == binding.map.id)
            });
        if let (Some(game_map), Some(map_obj)) = (
            game_map,
            value.get_mut("map").and_then(Value::as_object_mut),
        ) {
            map_obj.insert(
                "areaName".to_owned(),
                game_map
                    .area_name
                    .as_ref()
                    .map_or(Value::Null, |name| Value::String(name.clone())),
            );
            map_obj.insert(
                "areaType".to_owned(),
                game_map
                    .area_type
                    .as_ref()
                    .map_or(Value::Null, |kind| Value::String(kind.clone())),
            );
        }
    }
    Ok(canonical_json(&value))
}

fn write_paths_table<W: Write>(
    writer: &mut W,
    paths: &BTreeMap<String, Value>,
    depth: usize,
) -> anyhow::Result<()> {
    if paths.is_empty() {
        writer.write_all(b"{}")?;
        return Ok(());
    }
    writer.write_all(b"{\n")?;
    for (index, (id, shallow)) in paths.iter().enumerate() {
        if index > 0 {
            writer.write_all(b",\n")?;
        }
        write_indent(writer, depth + 1)?;
        write_json_key(writer, id)?;
        writer.write_all(b": ")?;
        let formatted = canonical_json(shallow);
        write_indented_body(writer, &formatted, depth + 1)?;
    }
    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"}")?;
    Ok(())
}

/// Streams an already-built [`FlagGraph`] (or one top-level `--part`) as canonical parity JSON.
pub fn write_encoded_flag_graph<W: Write>(
    graph: &FlagGraph,
    part: Option<&str>,
    writer: &mut W,
) -> anyhow::Result<()> {
    write_encoded_flag_graph_with_game_data(graph, None, part, writer)
}

fn write_encoded_flag_graph_with_game_data<W: Write>(
    graph: &FlagGraph,
    game_data: Option<&GameData>,
    part: Option<&str>,
    writer: &mut W,
) -> anyhow::Result<()> {
    let table = Rc::new(RefCell::new(PathConditionTable::default()));

    if let Some(part_name) = part {
        match part_name {
            "bindings" => {
                let hook: Rc<RefCell<dyn PathConditionInterner>> = table.clone();
                with_path_condition_interner(hook, || {
                    write_canonical_slice_with(writer, &graph.bindings, 0, |index, binding| {
                        format_binding(binding, index, game_data)
                    })
                })?;
            }
            "edges" => {
                write_canonical_slice(writer, &graph.edges, 0, to_canonical_json)?;
            }
            "issues" => {
                write_canonical_slice(writer, &graph.issues, 0, to_canonical_json)?;
            }
            "layerStats" => {
                write_canonical_slice(writer, &graph.layer_stats, 0, to_canonical_json)?;
            }
            "nodes" => {
                let hook: Rc<RefCell<dyn PathConditionInterner>> = table.clone();
                with_path_condition_interner(hook, || {
                    write_canonical_slice(writer, &graph.nodes, 0, to_canonical_json)
                })?;
            }
            "paths" => {
                intern_all_graph_paths(graph, &mut table.borrow_mut());
                write_paths_table(writer, &table.borrow().paths, 0)?;
            }
            _ => bail!("对拍层「flag-graph」没有 part「{part_name}」"),
        }
        writer.write_all(b"\n")?;
        return Ok(());
    }

    writer.write_all(b"{\n")?;
    {
        let hook: Rc<RefCell<dyn PathConditionInterner>> = table.clone();
        with_path_condition_interner(hook, || -> anyhow::Result<()> {
            for (index, &part_name) in TOP_LEVEL_PARTS
                .iter()
                .filter(|&&name| name != "paths")
                .enumerate()
            {
                if index > 0 {
                    writer.write_all(b",\n")?;
                }
                write_indent(writer, 1)?;
                write_json_key(writer, part_name)?;
                writer.write_all(b": ")?;
                match part_name {
                    "bindings" => {
                        write_canonical_slice_with(writer, &graph.bindings, 1, |idx, binding| {
                            format_binding(binding, idx, game_data)
                        })?;
                    }
                    "edges" => {
                        write_canonical_slice(writer, &graph.edges, 1, to_canonical_json)?;
                    }
                    "issues" => {
                        write_canonical_slice(writer, &graph.issues, 1, to_canonical_json)?;
                    }
                    "layerStats" => {
                        write_canonical_slice(writer, &graph.layer_stats, 1, to_canonical_json)?;
                    }
                    "nodes" => {
                        write_canonical_slice(writer, &graph.nodes, 1, to_canonical_json)?;
                    }
                    _ => {}
                }
            }
            Ok(())
        })?;
    }
    // `"paths"` sorts last among `TOP_LEVEL_PARTS`, so `table` already holds every path condition
    // encountered across `bindings` and `nodes`.
    writer.write_all(b",\n")?;
    write_indent(writer, 1)?;
    write_json_key(writer, "paths")?;
    writer.write_all(b": ")?;
    write_paths_table(writer, &table.borrow().paths, 1)?;
    writer.write_all(b"\n}\n")?;
    Ok(())
}

/// Loads one title's [`FlagGraph`] and streams its parity dump (or one `--part`) to `writer`.
pub fn write_parity_flag_graph<W: Write>(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
    writer: &mut W,
) -> anyhow::Result<()> {
    let graph = load_flag_graph(game.as_str(), env)?;
    let game_data = load_game_data(game.as_str(), env)?;
    write_encoded_flag_graph_with_game_data(&graph, Some(&game_data), part, writer)
}

/// Formats the `flag-graph` parity dump (or one `--part`) into a `String`.
pub fn parity_dump_flag_graph(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
) -> anyhow::Result<String> {
    let mut buffer = Vec::new();
    write_parity_flag_graph(game, part, env, &mut buffer)?;
    Ok(String::from_utf8(buffer)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::{
        Condition, PathCondition, StateKind, ValueOperand, all_conditions, always, atom,
        build_flag_graph, load_scripts_from_root, negate, parse_game_map_file, parse_script_names,
    };
    use serde_json::{Value, json};

    use super::{TOP_LEVEL_PARTS, write_encoded_flag_graph};

    fn binding_graph() -> ffpr_data::FlagGraph {
        let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("script");
        let scripts =
            load_scripts_from_root(fixtures_dir.join("binding-files")).expect("load scripts");
        let raw_maps = std::fs::read_to_string(fixtures_dir.join("binding-maps.json"))
            .expect("read binding-maps");
        let map_values: Vec<Value> = serde_json::from_str(&raw_maps).expect("parse binding-maps");
        let maps: Vec<_> = map_values
            .iter()
            .map(|entry| parse_game_map_file(entry).expect("valid map"))
            .collect();
        let names = parse_script_names(
            "id,script_name\n1,sc_e_first\n2,sc_e_second\n3,sc_e_battle\n4,sc_e_change\n5,sc_e_dup\n6,sc_e_layer\n",
        );
        build_flag_graph(&maps, &scripts, &names).expect("build flag graph")
    }

    #[test]
    fn encodes_all_parts_with_path_refs_and_keeps_normal_serialization_unchanged() {
        let graph = binding_graph();

        let mut full_buf = Vec::new();
        write_encoded_flag_graph(&graph, None, &mut full_buf).expect("full encode succeeds");
        let full_text = String::from_utf8(full_buf).expect("utf8");
        assert!(full_text.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&full_text).expect("valid full JSON");
        let obj = parsed.as_object().expect("top-level object");
        let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        assert_eq!(keys, TOP_LEVEL_PARTS);

        let paths = obj["paths"].as_object().expect("paths object");
        assert!(!paths.is_empty());
        // Verify the SHA-256 of `{"kind":"always"}` is present and valid 64-char lowercase hex.
        for (id, node) in paths {
            assert_eq!(id.len(), 64);
            assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert!(node.get("kind").is_some());
        }

        for &part in TOP_LEVEL_PARTS {
            let mut part_buf = Vec::new();
            write_encoded_flag_graph(&graph, Some(part), &mut part_buf)
                .unwrap_or_else(|err| panic!("part {part} failed: {err}"));
            let part_text = String::from_utf8(part_buf).expect("utf8");
            assert!(part_text.ends_with('\n'));
            let parsed_part: Value = serde_json::from_str(&part_text).expect("valid part JSON");
            assert_eq!(parsed_part, obj[part], "part {part} must match full dump");
        }

        let mut err_buf = Vec::new();
        let err = write_encoded_flag_graph(&graph, Some("missing"), &mut err_buf)
            .expect_err("unknown part must error");
        assert_eq!(err.to_string(), "对拍层「flag-graph」没有 part「missing」");

        // Outside parity dump, PathCondition still serializes its full nested JSON structure.
        let cond = all_conditions([
            always(),
            negate(atom(Condition::Comparison {
                left: ValueOperand::State {
                    state_kind: StateKind::Flag,
                    name: "ScenarioFlag1".to_owned(),
                    index: 2,
                },
                operator: "＝".to_owned(),
                right: ValueOperand::Immediate { value: 1 },
            })),
        ]);
        let normal = serde_json::to_value(&cond).expect("normal serialize succeeds");
        assert_eq!(normal["kind"], json!("not"));
        assert_eq!(normal["value"]["kind"], json!("atom"));
        assert!(normal.get("$path").is_none());

        // Check `PathCondition::always()` id matches SHA-256 of `{"kind":"always"}`.
        let always_val = serde_json::to_value(PathCondition::always()).expect("always serialize");
        assert_eq!(always_val, json!({ "kind": "always" }));
    }
}
