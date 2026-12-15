//! Bind exported map objects to scripts within the object's own package and submap.
//!
//! Corresponds to `src/data/script/bindings.ts`. Duplicate script names are never resolved by
//! global order; missing and ambiguous candidates remain explicit issues.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::export::{CellTuple, EventTrigger, GameMapFile, MapExitKind, Npc};

use super::cfg::{PathCondition, all_conditions, always, any_conditions, negate};
use super::conditions::condition_of_entity;
use super::effects::{ScriptEffect, summarize_script};
use super::files::{ScriptFile, ScriptFileIndex};
use super::ir::{Script, ScriptParseError, main_entry_point, parse_script};
use super::paths::{LayerVisibility, PuppetVisibility, analyze_visibility};

/// A uniquely resolved script file paired with its parsed IR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedScript {
    pub name: String,
    pub file: ScriptFile,
    pub script: Arc<Script>,
}

/// Diagnostic category for map-script binding and flag-graph resolution failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingIssueKind {
    MissingScript,
    AmbiguousScript,
    InvalidCondition,
    DynamicContinuation,
}

/// Diagnostic emitted when a map object cannot be unambiguously bound to a script or condition.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingIssue {
    pub map_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    pub kind: BindingIssueKind,
    pub reason: String,
    pub candidates: Vec<String>,
}

/// Outcome of resolving one script name within a map's package and submap.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptResolution {
    Resolved(ResolvedScript),
    Issue(BindingIssue),
}

/// Kind of map object bound to an event script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoundObjectKind {
    Event,
    Npc,
    Exit,
}

/// One map event, NPC, or exit bound to its script and trigger availability condition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundObject {
    pub id: String,
    pub map_id: i64,
    pub map_name: String,
    pub object_kind: BoundObjectKind,
    pub object_name: String,
    pub cell: Option<CellTuple>,
    pub entity_id: Option<i64>,
    pub object_type: Option<i64>,
    pub script_id: i64,
    pub script_name: String,
    pub resolved: ResolvedScript,
    pub layer: Option<String>,
    pub availability: PathCondition,
}

/// `Show`/`Hide` paths bound to one entity by the map main script's `SetPuppet` calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PuppetEntityVisibility {
    pub show: Vec<PathCondition>,
    pub hide: Vec<PathCondition>,
}

/// All resolved scripts, visibility conditions, bound objects, and binding issues for one map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapBinding {
    pub map: GameMapFile,
    pub main_script: Option<ResolvedScript>,
    /// Main-entry effects, including effects reached through static `Call` edges.
    pub main_effects: Vec<ScriptEffect>,
    pub layers: Vec<LayerVisibility>,
    pub puppets: Vec<PuppetVisibility>,
    /// Per entity id: the map-load `Show`/`Hide` paths that decide whether it is visible.
    pub puppet_visibility: IndexMap<i64, PuppetEntityVisibility>,
    pub objects: Vec<BoundObject>,
    pub issues: Vec<BindingIssue>,
}

/// Aggregated bindings across all exported maps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapBindings {
    pub maps: Vec<MapBinding>,
    pub issues: Vec<BindingIssue>,
}

pub(crate) type ParsedScriptCache = HashMap<String, Arc<Script>>;

/// Binds every exported map's main script, events, and NPCs against `scripts` and `script_names`.
pub fn bind_map_scripts<M: Borrow<GameMapFile>>(
    maps: &[M],
    scripts: &ScriptFileIndex,
    script_names: &IndexMap<i64, String>,
) -> Result<MapBindings, ScriptParseError> {
    let (bindings, _, _) = bind_map_scripts_with_cache(maps, scripts, script_names)?;
    Ok(bindings)
}

pub(crate) fn bind_map_scripts_with_cache<M: Borrow<GameMapFile>>(
    maps: &[M],
    scripts: &ScriptFileIndex,
    script_names: &IndexMap<i64, String>,
) -> Result<(MapBindings, ParsedScriptCache, Vec<Vec<String>>), ScriptParseError> {
    let mut bound_maps = Vec::with_capacity(maps.len());
    let mut all_issues = Vec::new();
    let mut visibility_issues = Vec::with_capacity(maps.len());
    let mut parsed_cache = ParsedScriptCache::new();
    for map in maps {
        let (binding, map_visibility_issues) =
            bind_map(map.borrow(), scripts, script_names, &mut parsed_cache)?;
        all_issues.extend(binding.issues.iter().cloned());
        bound_maps.push(binding);
        visibility_issues.push(map_visibility_issues);
    }
    Ok((
        MapBindings {
            maps: bound_maps,
            issues: all_issues,
        },
        parsed_cache,
        visibility_issues,
    ))
}

/// Resolves `script_name` strictly inside `map`'s package and submap (disk or inline).
pub fn resolve_map_script(
    index: &ScriptFileIndex,
    map: &GameMapFile,
    script_name: &str,
) -> Result<ScriptResolution, ScriptParseError> {
    resolve_map_script_with_cache(index, map, script_name, None)
}

pub(crate) fn resolve_map_script_with_cache(
    index: &ScriptFileIndex,
    map: &GameMapFile,
    script_name: &str,
    parsed_cache: Option<&mut ParsedScriptCache>,
) -> Result<ScriptResolution, ScriptParseError> {
    let disk_prefix = format!("Res/Map/{}/{}/", map.package_name, map.name);
    let inline_prefix = format!("Res/Map/{}/package.json:{}:", map.package_name, map.name);
    let candidates: Vec<&ScriptFile> = index
        .by_name
        .get(&script_name.to_lowercase())
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter(|file| {
            file.location.starts_with(&disk_prefix) || file.location.starts_with(&inline_prefix)
        })
        .collect();

    if candidates.len() != 1 {
        let kind = if candidates.is_empty() {
            BindingIssueKind::MissingScript
        } else {
            BindingIssueKind::AmbiguousScript
        };
        let reason = if candidates.is_empty() {
            format!(
                "地图 {}（{}/{}）找不到脚本 {script_name}",
                map.id, map.package_name, map.name
            )
        } else {
            format!(
                "地图 {} 的脚本 {script_name} 有 {} 份同包候选，不能猜测",
                map.id,
                candidates.len()
            )
        };
        return Ok(ScriptResolution::Issue(BindingIssue {
            map_id: map.id,
            object_name: None,
            script_id: None,
            script_name: Some(script_name.to_owned()),
            kind,
            reason,
            candidates: candidates
                .iter()
                .map(|file| file.location.clone())
                .collect(),
        }));
    }

    let file = candidates[0];
    let script = if let Some(cached) = parsed_cache
        .as_deref()
        .and_then(|cache| cache.get(&file.location))
    {
        Arc::clone(cached)
    } else {
        let parsed = Arc::new(parse_script(&file.value, Some(&file.name))?);
        if let Some(cache) = parsed_cache {
            cache.insert(file.location.clone(), Arc::clone(&parsed));
        }
        parsed
    };
    Ok(ScriptResolution::Resolved(ResolvedScript {
        name: script_name.to_owned(),
        file: file.clone(),
        script,
    }))
}

struct MapBindContext<'a> {
    map: &'a GameMapFile,
    scripts: &'a ScriptFileIndex,
    script_names: &'a IndexMap<i64, String>,
    parsed_cache: &'a mut ParsedScriptCache,
    objects: Vec<BoundObject>,
    issues: Vec<BindingIssue>,
}

fn bind_map(
    map: &GameMapFile,
    scripts: &ScriptFileIndex,
    script_names: &IndexMap<i64, String>,
    parsed_cache: &mut ParsedScriptCache,
) -> Result<(MapBinding, Vec<String>), ScriptParseError> {
    let mut issues = Vec::new();
    let main_name = format!(
        "sc_map_{}",
        map.name.strip_prefix("Map_").unwrap_or(&map.name)
    );
    let main_resolution =
        resolve_map_script_with_cache(scripts, map, &main_name, Some(parsed_cache))?;
    let main_needed = map
        .events
        .iter()
        .any(|event| matches!(event.layer.as_deref(), Some(layer) if layer != "entity_default"));
    let resolved_main = match main_resolution {
        ScriptResolution::Resolved(resolved) => Some(resolved),
        ScriptResolution::Issue(issue) => {
            if main_needed {
                issues.push(issue);
            }
            None
        }
    };

    let (layers, puppets, visibility_issues) = match &resolved_main {
        Some(main) => {
            let analysis = analyze_visibility(&main.script);
            (analysis.layers, analysis.puppets, analysis.issues)
        }
        None => (Vec::new(), Vec::new(), vec!["地图主脚本未绑定".to_owned()]),
    };

    let main_effects = match &resolved_main {
        Some(main) => {
            let entry = main_entry_point(&main.script);
            summarize_script(&main.script)
                .effects
                .into_iter()
                .filter(|effect| effect.entry_point == entry)
                .collect()
        }
        None => Vec::new(),
    };

    let puppet_visibility = match &resolved_main {
        Some(main) => entity_visibility(&main.script, &puppets),
        None => IndexMap::new(),
    };

    let mut context = MapBindContext {
        map,
        scripts,
        script_names,
        parsed_cache,
        objects: Vec::new(),
        issues,
    };
    for (index, event) in map.events.iter().enumerate() {
        bind_event(&mut context, event, index, &layers, &puppet_visibility)?;
    }
    for (index, npc) in map.npcs.iter().enumerate() {
        bind_npc(&mut context, npc, index)?;
    }

    Ok((
        MapBinding {
            map: map.clone(),
            main_script: resolved_main,
            main_effects,
            layers,
            puppets,
            puppet_visibility,
            objects: context.objects,
            issues: context.issues,
        },
        visibility_issues,
    ))
}

fn bind_event(
    context: &mut MapBindContext<'_>,
    event: &EventTrigger,
    ordinal: usize,
    layers: &[LayerVisibility],
    puppet_visibility: &IndexMap<i64, PuppetEntityVisibility>,
) -> Result<(), ScriptParseError> {
    let map = context.map;
    let Some(script_id) = event.script_id.filter(|&id| id > 0) else {
        return Ok(());
    };
    let Some(script_name) = context
        .script_names
        .get(&script_id)
        .filter(|name| !name.is_empty())
    else {
        context.issues.push(BindingIssue {
            map_id: map.id,
            object_name: Some(event.name.clone()),
            script_id: Some(script_id),
            script_name: None,
            kind: BindingIssueKind::MissingScript,
            reason: format!("script.csv 没有脚本 ID {script_id}"),
            candidates: Vec::new(),
        });
        return Ok(());
    };
    let resolved = match resolve_map_script_with_cache(
        context.scripts,
        map,
        script_name,
        Some(context.parsed_cache),
    )? {
        ScriptResolution::Resolved(resolved) => resolved,
        ScriptResolution::Issue(mut issue) => {
            issue.object_name = Some(event.name.clone());
            issue.script_id = Some(script_id);
            context.issues.push(issue);
            return Ok(());
        }
    };
    let availability = event_availability(
        event,
        layers,
        puppet_visibility,
        map.id,
        &mut context.issues,
    );
    let object_kind = if is_event_exit(map, event.cell) {
        BoundObjectKind::Exit
    } else if event.object_type == Some(6) {
        BoundObjectKind::Npc
    } else {
        BoundObjectKind::Event
    };
    context.objects.push(BoundObject {
        id: object_id(map.id, "event", script_id, event.cell, ordinal),
        map_id: map.id,
        map_name: map.name.clone(),
        object_kind,
        object_name: event.name.clone(),
        cell: event.cell,
        entity_id: event.entity_id,
        object_type: event.object_type,
        script_id,
        script_name: script_name.clone(),
        resolved,
        layer: event.layer.clone(),
        availability,
    });
    Ok(())
}

fn bind_npc(
    context: &mut MapBindContext<'_>,
    npc: &Npc,
    ordinal: usize,
) -> Result<(), ScriptParseError> {
    let map = context.map;
    let Some(script_id) = npc.script_id.filter(|&id| id > 0) else {
        return Ok(());
    };
    if context
        .objects
        .iter()
        .any(|object| object.script_id == script_id && same_cell(object.cell, npc.cell))
    {
        return Ok(());
    }
    let Some(script_name) = context
        .script_names
        .get(&script_id)
        .filter(|name| !name.is_empty())
    else {
        context.issues.push(BindingIssue {
            map_id: map.id,
            object_name: Some(npc.name.clone()),
            script_id: Some(script_id),
            script_name: None,
            kind: BindingIssueKind::MissingScript,
            reason: format!("script.csv 没有脚本 ID {script_id}"),
            candidates: Vec::new(),
        });
        return Ok(());
    };
    let resolved = match resolve_map_script_with_cache(
        context.scripts,
        map,
        script_name,
        Some(context.parsed_cache),
    )? {
        ScriptResolution::Resolved(resolved) => resolved,
        ScriptResolution::Issue(mut issue) => {
            issue.object_name = Some(npc.name.clone());
            issue.script_id = Some(script_id);
            context.issues.push(issue);
            return Ok(());
        }
    };
    context.objects.push(BoundObject {
        id: object_id(map.id, "npc", script_id, Some(npc.cell), ordinal),
        map_id: map.id,
        map_name: map.name.clone(),
        object_kind: BoundObjectKind::Npc,
        object_name: npc.name.clone(),
        cell: Some(npc.cell),
        entity_id: npc.entity_id,
        object_type: Some(npc.object_type),
        script_id,
        script_name: script_name.clone(),
        resolved,
        layer: None,
        availability: always(),
    });
    Ok(())
}

fn visible_path(visibility: Option<&PuppetEntityVisibility>) -> Option<PathCondition> {
    let visibility = visibility?;
    if visibility.show.is_empty() && visibility.hide.is_empty() {
        return None;
    }
    let mut branches = Vec::with_capacity(visibility.show.len() + visibility.hide.len());
    branches.extend(visibility.show.iter().cloned());
    for hide in &visibility.hide {
        branches.push(negate(hide.clone()));
    }
    Some(any_conditions(branches))
}

fn entity_visibility(
    script: &Script,
    puppets: &[PuppetVisibility],
) -> IndexMap<i64, PuppetEntityVisibility> {
    let mut entries: HashMap<i64, Vec<i64>> = HashMap::new();
    for instruction in &script.instructions {
        if instruction.mnemonic != "SetPuppet" {
            continue;
        }
        let Some(&entity_id) = instruction.operands.i_values.get(1) else {
            continue;
        };
        let Some(&entry_point) = instruction.operands.i_values.get(2) else {
            continue;
        };
        entries.entry(entry_point).or_default().push(entity_id);
    }

    let mut found: IndexMap<i64, PuppetEntityVisibility> = IndexMap::new();
    for puppet in puppets {
        let Ok(entry_key) = i64::try_from(puppet.entry_point) else {
            continue;
        };
        let Some(entity_ids) = entries.get(&entry_key) else {
            continue;
        };
        for &entity_id in entity_ids {
            let entry = found
                .entry(entity_id)
                .or_insert_with(|| PuppetEntityVisibility {
                    show: Vec::new(),
                    hide: Vec::new(),
                });
            if puppet.visible {
                entry.show.push(puppet.path.clone());
            } else {
                entry.hide.push(puppet.path.clone());
            }
        }
    }
    found
}

fn event_availability(
    event: &EventTrigger,
    layers: &[LayerVisibility],
    puppet_visibility: &IndexMap<i64, PuppetEntityVisibility>,
    map_id: i64,
    issues: &mut Vec<BindingIssue>,
) -> PathCondition {
    let own = event
        .condition
        .as_ref()
        .map(|conditions| all_conditions(conditions.iter().map(condition_of_entity)));
    let Some(layer_name) = event
        .layer
        .as_deref()
        .filter(|&layer| layer != "entity_default")
    else {
        return own.unwrap_or_else(always);
    };

    let site_paths: Vec<PathCondition> = layers
        .iter()
        .filter(|layer| layer.layer == layer_name)
        .map(|layer| layer.path.clone())
        .collect();
    let layer_path = (!site_paths.is_empty()).then(|| any_conditions(site_paths));
    if let (Some(own_path), Some(layer_path)) = (&own, &layer_path) {
        return all_conditions([own_path.clone(), layer_path.clone()]);
    }
    if let Some(layer_path) = layer_path {
        return layer_path;
    }

    // 11-24 live map 195: a map main script can show/hide the event's own solid entity with
    // SetPuppet + Show/Hide instead of SetEntities. The event layer condition then has no direct
    // SetEntities site, but the entity's visibility paths still decide whether to interact.
    let entity_path = event
        .entity_id
        .and_then(|id| visible_path(puppet_visibility.get(&id)));
    if let (Some(own_path), Some(entity_path)) = (&own, &entity_path) {
        return all_conditions([own_path.clone(), entity_path.clone()]);
    }
    if let Some(entity_path) = entity_path {
        return entity_path;
    }
    if let Some(own_path) = own {
        return own_path;
    }

    issues.push(BindingIssue {
        map_id,
        object_name: Some(event.name.clone()),
        script_id: event.script_id,
        script_name: None,
        kind: BindingIssueKind::InvalidCondition,
        reason: format!("事件层 {layer_name} 的显隐条件无法求出"),
        candidates: Vec::new(),
    });
    PathCondition::unknown(format!("事件层 {layer_name} 的显隐条件未知"))
}

fn is_event_exit(map: &GameMapFile, cell: Option<CellTuple>) -> bool {
    let Some([x, y]) = cell else {
        return false;
    };
    map.exits
        .iter()
        .any(|exit| exit.kind == MapExitKind::Event && exit.cell[0] == x && exit.cell[1] == y)
}

fn object_id(
    map_id: i64,
    kind: &str,
    script_id: i64,
    cell: Option<CellTuple>,
    ordinal: usize,
) -> String {
    match cell {
        Some([x, y]) => format!("{map_id}:{kind}:{script_id}:{x},{y}:{ordinal}"),
        None => format!("{map_id}:{kind}:{script_id}:?:{ordinal}"),
    }
}

fn same_cell(left: Option<CellTuple>, right: CellTuple) -> bool {
    matches!(left, Some([x, y]) if x == right[0] && y == right[1])
}

#[cfg(test)]
mod tests {
    use super::{BindingIssueKind, BoundObjectKind, MapBinding, bind_map_scripts};
    use crate::script::conditions::{FlagState, Truth, evaluate_path};
    use crate::script::test_support::{binding_maps, binding_script_names, binding_scripts};

    fn bindings() -> Vec<MapBinding> {
        bind_map_scripts(&binding_maps(), &binding_scripts(), &binding_script_names())
            .expect("binding fixtures should bind")
            .maps
    }

    fn map_binding(maps: &[MapBinding], id: i64) -> &MapBinding {
        maps.iter()
            .find(|candidate| candidate.map.id == id)
            .unwrap_or_else(|| panic!("test map {id} was not bound"))
    }

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|&(key, value)| (key.to_owned(), value))
            .collect()
    }

    #[test]
    fn duplicate_script_names_resolve_within_object_package_and_submap() {
        let maps = bindings();
        let first = map_binding(&maps, 90010);
        let second = map_binding(&maps, 90011);
        let event_a = first
            .objects
            .iter()
            .find(|object| object.object_kind == BoundObjectKind::Event && object.script_id == 5);
        let event_b = second.objects.iter().find(|object| object.script_id == 5);
        assert_eq!(
            event_a.map(|object| object.resolved.file.location.as_str()),
            Some("Res/Map/Map_90010/Map_90010/sc_e_dup.json")
        );
        assert_eq!(
            event_b.map(|object| object.resolved.file.location.as_str()),
            Some("Res/Map/Map_90010/Map_90010_1/sc_e_dup.json")
        );
    }

    #[test]
    fn ambiguous_duplicate_scripts_in_same_submap_report_issue_instead_of_guessing() {
        let reports = bindings();
        let ambiguous = map_binding(&reports, 90020);
        assert_eq!(ambiguous.objects.len(), 0);
        let issue = ambiguous
            .issues
            .iter()
            .find(|candidate| candidate.kind == BindingIssueKind::AmbiguousScript)
            .expect("ambiguous-script issue should exist");
        assert_eq!(issue.script_name.as_deref(), Some("sc_e_dup"));
        assert_eq!(issue.candidates.len(), 2);
    }

    #[test]
    fn event_layers_combine_with_object_conditions_and_event_exits_are_tagged_exit() {
        let reports = bindings();
        let report = map_binding(&reports, 90010);
        assert!(report.main_script.is_some());
        let layer = report
            .layers
            .iter()
            .find(|candidate| candidate.layer == "ev_spec")
            .expect("ev_spec layer should exist");
        assert_eq!(
            evaluate_path(&layer.path, &flags(&[("ScenarioFlag1[10]", 0)])),
            Truth::True
        );
        assert_eq!(
            evaluate_path(&layer.path, &flags(&[("ScenarioFlag1[10]", 1)])),
            Truth::False
        );

        let layered = report
            .objects
            .iter()
            .find(|object| object.script_name == "sc_e_layer")
            .expect("sc_e_layer object should exist");
        assert_eq!(layered.object_kind, BoundObjectKind::Npc);
        assert_eq!(
            report
                .objects
                .iter()
                .filter(|object| object.script_name == "sc_e_layer")
                .count(),
            1
        );
        assert_eq!(
            evaluate_path(&layered.availability, &flags(&[("ScenarioFlag1[10]", 0)])),
            Truth::True
        );
        assert_eq!(
            evaluate_path(&layered.availability, &flags(&[("ScenarioFlag1[10]", 1)])),
            Truth::False
        );

        let conditioned = report
            .objects
            .iter()
            .find(|object| object.script_name == "sc_e_second")
            .expect("sc_e_second object should exist");
        assert_eq!(
            evaluate_path(
                &conditioned.availability,
                &flags(&[("ScenarioFlag1[20]", 1)])
            ),
            Truth::True
        );
        assert_eq!(
            evaluate_path(
                &conditioned.availability,
                &flags(&[("ScenarioFlag1[20]", 0)])
            ),
            Truth::False
        );

        let exit = report
            .objects
            .iter()
            .find(|object| object.script_name == "sc_e_change");
        assert_eq!(
            exit.map(|object| object.object_kind),
            Some(BoundObjectKind::Exit)
        );
    }

    #[test]
    fn npc_and_event_on_same_map_bind_separately_without_dropping_npc() {
        let reports = bindings();
        let report = map_binding(&reports, 90010);
        let npc = report
            .objects
            .iter()
            .find(|object| {
                object.object_kind == BoundObjectKind::Npc && object.script_name == "sc_e_dup"
            })
            .expect("sc_e_dup npc should exist");
        assert_eq!(npc.cell, Some([7, 7]));
        assert_eq!(npc.script_name, "sc_e_dup");
        assert_eq!(
            npc.resolved.file.location,
            "Res/Map/Map_90010/Map_90010/sc_e_dup.json"
        );
    }

    #[test]
    fn puppet_visibility_from_main_script_guards_event_and_round_trips_json() {
        let mut maps = binding_maps();
        maps.truncate(1);
        maps[0].npcs.clear();
        maps[0].events.truncate(1);
        maps[0].events[0].layer = Some("ev_puppet_only".to_owned());
        maps[0].events[0].entity_id = Some(42);
        maps[0].events[0].condition = None;

        let mut scripts = binding_scripts();
        let main_json = serde_json::json!({
            "Name": "sc_map_90010",
            "Segments": [
                { "Label": "Main", "EntryPoint": 0, "Count": 4 },
                { "Label": "Puppet_42", "EntryPoint": 4, "Count": 2 }
            ],
            "Mnemonics": [
                { "mnemonic": "Branch", "type": 1, "operands": { "iValues": [77, 1, 2], "rValues": [], "sValues": ["ScenarioFlag1", "＝", "imm"] } },
                { "mnemonic": "Exit", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": [] } },
                { "mnemonic": "SetPuppet", "type": 1, "operands": { "iValues": [0, 42, 4], "rValues": [], "sValues": [] } },
                { "mnemonic": "Exit", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": [] } },
                { "mnemonic": "Show", "type": 2, "operands": { "iValues": [], "rValues": [], "sValues": [] } },
                { "mnemonic": "Exit", "type": 2, "operands": { "iValues": [], "rValues": [], "sValues": [] } }
            ]
        });
        for file in &mut scripts.files {
            if file.name == "sc_map_90010" {
                file.value = main_json.clone().into();
            }
        }
        if let Some(group) = scripts.by_name.get_mut("sc_map_90010") {
            for file in group {
                file.value = main_json.clone().into();
            }
        }

        let bound = bind_map_scripts(&maps, &scripts, &binding_script_names())
            .expect("puppet visibility map should bind");
        let map_bound = &bound.maps[0];
        assert!(map_bound.puppet_visibility.contains_key(&42));
        let event = &map_bound.objects[0];
        assert_eq!(
            evaluate_path(&event.availability, &flags(&[("ScenarioFlag1[77]", 1)])),
            Truth::True
        );
        assert_eq!(
            evaluate_path(&event.availability, &flags(&[("ScenarioFlag1[77]", 0)])),
            Truth::False
        );

        let canonical =
            crate::parity::to_canonical_json(map_bound).expect("MapBinding serializes cleanly");
        assert!(canonical.contains(r#""42": {"#));
        let round_tripped: MapBinding =
            serde_json::from_str(&canonical).expect("MapBinding round-trips through JSON");
        assert_eq!(round_tripped, *map_bound);
    }
}
