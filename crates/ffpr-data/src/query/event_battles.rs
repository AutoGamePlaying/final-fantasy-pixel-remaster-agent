//! Scripted battles (`docs/migration-plan.md` §2 principle 2, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/event-battles.ts`. `Encount` and `EncountBoss` effects name a
//! `monster_party.csv` party that may never appear in the terrain encounter table: FF5 groups
//! 441/442/443 (Karlabos, Siren, Magissa) exist only in event scripts. The flag graph has already
//! followed `ChangeMap`/`ChangeScript`/battle continuations, so every node here is a real map
//! object the player can reach.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::script::{FlagGraph, ScriptEffectPayload};

/// One scripted battle group referenced by a reachable map event node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBattleGroup {
    pub group_id: i64,
    /// True when at least one occurrence is `EncountBoss`; a story `Encount` stays false.
    pub boss: bool,
    pub map_id: i64,
    pub event_id: String,
    pub object_name: String,
    pub script_name: String,
}

/// Returns one row per event object and group, even when several branches reach the same battle.
pub fn event_battle_groups(graph: &FlagGraph) -> Vec<EventBattleGroup> {
    let mut found: IndexMap<(String, i64), EventBattleGroup> = IndexMap::new();
    for node in &graph.nodes {
        for entry in &node.effects {
            let ScriptEffectPayload::Battle {
                group: Some(group),
                boss,
                ..
            } = &entry.effect.payload
            else {
                continue;
            };
            let key = (node.id.clone(), *group);
            let prev_boss = found.get(&key).is_some_and(|previous| previous.boss);
            found.insert(
                key,
                EventBattleGroup {
                    group_id: *group,
                    boss: prev_boss || *boss,
                    map_id: node.map_id,
                    event_id: node.id.clone(),
                    object_name: node.object_name.clone(),
                    script_name: node.script_name.clone(),
                },
            );
        }
    }
    let mut result: Vec<EventBattleGroup> = found.into_values().collect();
    result.sort_by(|left, right| {
        left.group_id
            .cmp(&right.group_id)
            .then_with(|| left.map_id.cmp(&right.map_id))
    });
    result
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use crate::export::{GameMapFile, parse_game_map_file};
    use crate::query::{
        EncounterGroupOrigin, GameData, boss_group_by_id, encounter_group_by_id, load_game_data,
    };
    use crate::script::{FlagGraph, ScriptFile, ScriptFileIndex, ScriptSource, build_flag_graph};
    use crate::shared::Env;

    fn fixture_game_data() -> Arc<GameData> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
            .to_string_lossy()
            .into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ]);
        load_game_data("ff1", &env).expect("fixture game data loads")
    }

    fn instruction(mnemonic: &str, i_values: &[i64]) -> Value {
        json!({
            "mnemonic": mnemonic,
            "type": 1,
            "operands": { "iValues": i_values, "rValues": [], "sValues": [] }
        })
    }

    fn script_file(name: &str, mnemonics: &[&str]) -> ScriptFile {
        let encoded: Vec<Value> = mnemonics
            .iter()
            .map(|&mnemonic| match mnemonic {
                "EncountBoss" => instruction(mnemonic, &[441]),
                "Encount" => instruction(mnemonic, &[400]),
                _ => instruction(mnemonic, &[]),
            })
            .collect();
        ScriptFile {
            name: name.to_owned(),
            aliases: vec![name.to_owned()],
            source: ScriptSource::Disk,
            location: format!("Res/Map/Map_TestTown/Map_90010/{name}.json"),
            value: json!({
                "Name": name,
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": mnemonics.len() }],
                "Mnemonics": encoded,
            })
            .into(),
        }
    }

    fn script_index(files: Vec<ScriptFile>) -> ScriptFileIndex {
        let mut by_name = IndexMap::new();
        for file in &files {
            by_name.insert(file.name.to_lowercase(), vec![file.clone()]);
        }
        ScriptFileIndex { files, by_name }
    }

    fn make_event(file: &str, name: &str, cell: [i64; 2], script_id: i64) -> Value {
        json!({
            "file": file,
            "name": name,
            "cell": cell,
            "rect": { "x1": cell[0], "y1": cell[1], "x2": cell[0], "y2": cell[1] },
            "scriptId": script_id,
            "objectType": 10,
            "entityId": script_id,
            "encounterGroupId": null,
            "monsterIds": null,
            "layer": file.strip_suffix(".json").unwrap_or(file),
            "condition": null,
            "inline": false,
        })
    }

    fn make_map() -> GameMapFile {
        parse_game_map_file(&json!({
            "id": 90010,
            "name": "Map_90010",
            "packageName": "Map_TestTown",
            "assetName": "map_90010",
            "events": [
                make_event("ev_boss.json", "测试首领", [1, 1], 1),
                make_event("ev_story.json", "测试剧情战", [2, 2], 2),
                make_event("ev_plain.json", "测试普通事件", [3, 3], 3),
            ],
        }))
        .expect("valid test map")
    }

    fn build_graph() -> FlagGraph {
        let maps = [make_map()];
        let scripts = script_index(vec![
            script_file("sc_boss", &["Nop", "EncountBoss", "EncountBoss", "Exit"]),
            script_file("sc_story", &["Nop", "Encount", "Exit"]),
            script_file("sc_plain", &["Nop", "Exit"]),
        ]);
        let names = IndexMap::from([
            (1, "sc_boss".to_owned()),
            (2, "sc_story".to_owned()),
            (3, "sc_plain".to_owned()),
        ]);
        build_flag_graph(&maps, &scripts, &names).expect("flag graph builds")
    }

    /// Ported from `test/data/query/event-battles.test.ts`.
    #[test]
    fn scripted_encount_boss_group_resolves_party_and_monster_names_without_terrain_rows() {
        let data = fixture_game_data();
        let built = build_graph();
        let group = encounter_group_by_id(&data, 441, Some(&built));
        assert_eq!(group.reason, None);
        let value = group.value.expect("group 441 resolves");
        assert_eq!(value.monster_ids, vec![50]);
        assert_eq!(value.monster_names, Some(vec![Some("测试怪".to_owned())]));
        assert!(value.rows.is_empty());
        assert_eq!(value.boss, Some(true));
        let origin = value
            .origins
            .as_deref()
            .and_then(|list| list.first())
            .expect("origin present");
        match origin {
            EncounterGroupOrigin::Event {
                boss,
                map_id,
                object_name,
                script_name,
                ..
            } => {
                assert!(*boss);
                assert_eq!(*map_id, 90010);
                assert_eq!(object_name, "测试首领");
                assert_eq!(script_name, "sc_boss");
            }
            other => panic!("expected event origin, got {other:?}"),
        }
        assert!(
            !data
                .maps
                .iter()
                .flat_map(|entry| &entry.events)
                .any(|event| event.encounter_group_id == Some(441))
        );
    }

    /// Ported from `test/data/query/event-battles.test.ts`.
    #[test]
    fn boss_group_by_id_accepts_encount_boss_and_rejects_story_encount() {
        let data = fixture_game_data();
        let built = build_graph();
        assert_eq!(
            boss_group_by_id(&data, 441, Some(&built))
                .value
                .map(|group| group.group_id),
            Some(441)
        );
        let story = encounter_group_by_id(&data, 400, Some(&built));
        let story_val = story.value.expect("story group 400 resolves");
        assert_eq!(story_val.boss, Some(false));
        let rejected = boss_group_by_id(&data, 400, Some(&built));
        assert_eq!(rejected.value, None);
        assert!(
            rejected
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("不是由 EncountBoss 触发")
        );
    }

    /// Ported from `test/data/query/event-battles.test.ts`.
    #[test]
    fn random_encounter_group_returns_terrain_monsters_and_random_origin() {
        let data = fixture_game_data();
        let built = build_graph();
        let group = encounter_group_by_id(&data, 700, Some(&built));
        let value = group.value.expect("random group 700 resolves");
        assert_eq!(value.monster_ids, vec![50, 50]);
        assert_eq!(
            value.monster_names,
            Some(vec![Some("测试怪".to_owned()), Some("测试怪".to_owned())])
        );
        assert_eq!(value.boss, Some(false));
        assert!(matches!(
            value.origins.as_deref().and_then(|list| list.first()),
            Some(EncounterGroupOrigin::Random { .. })
        ));
        assert_eq!(boss_group_by_id(&data, 700, Some(&built)).value, None);
    }

    /// Ported from `test/data/query/event-battles.test.ts`.
    #[test]
    fn missing_flag_graph_never_guesses_boss_and_unknown_group_never_becomes_empty() {
        let data = fixture_game_data();
        let no_graph = boss_group_by_id(&data, 441, None);
        assert_eq!(no_graph.value, None);
        assert!(
            no_graph
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到遇敌组 441")
        );
        assert!(
            boss_group_by_id(&data, 700, None)
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有提供旗标图")
        );
        let built = build_graph();
        let missing = encounter_group_by_id(&data, 999, Some(&built));
        assert_eq!(missing.value, None);
        assert!(
            missing
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到遇敌组 999")
        );
    }
}
