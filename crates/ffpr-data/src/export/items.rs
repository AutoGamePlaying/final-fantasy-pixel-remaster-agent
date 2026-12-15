//! Item effects from `Data/Master/item.csv` and the ability row named by its effect asset and
//! function group (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/items.ts`. Function groups 23/24 are `Unique`; the concrete
//! recovery amount lives on the matching `ability.csv` row (`process_prog` plus `data_a`/`b`/`c`),
//! not in `standard_value`.
//!
//! 11-23 task 63: potions and ethers use `Unique`, so the bridge's `Recovery`/`RecoveryEx`
//! inference returned null. These rows also carry the revive share (`CURE_DEAD` `data_c`,
//! sixteenths of max HP) and the full-restore flags (`ELIXIR` `data_a` bitmask).

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::shared::{floor_div, js_round};

use super::csv::{csv_integer, is_js_whitespace, none_as_null, parse_csv_table};
use super::internal_types::MessageTables;
use super::types::{ContentEntry, GameItem, ItemKind, ItemRestores, ItemRevive};

/// One row from `Data/Master/item.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemMasterRow {
    pub id: i64,
    pub type_id: Option<i64>,
    pub battle_effect_asset_id: Option<i64>,
    pub battle_function_group_id: Option<i64>,
    pub menu_function_group_id: Option<i64>,
    pub condition_group_id: Option<i64>,
}

/// One row from `Data/Master/ability.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbilityMasterRow {
    pub id: i64,
    pub type_id: Option<i64>,
    pub battle_effect_asset_id: Option<i64>,
    pub battle_function_group_id: Option<i64>,
    pub menu_function_group_id: Option<i64>,
    pub process_prog: String,
    pub data_a: i64,
    pub data_b: i64,
    pub data_c: i64,
}

/// One function slot (`function{1..3}_id` and its positive value parameters) in
/// `function_group.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionGroupSlot {
    pub id: i64,
    pub values: Vec<i64>,
}

/// One row from `Data/Master/condition.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConditionMasterRow {
    pub id: i64,
    pub condition_type: Option<i64>,
    pub name_key: Option<String>,
}

/// Collection of master tables used to infer item recovery, revive, and status-cure effects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemMasterTables {
    pub items: Vec<ItemMasterRow>,
    pub abilities: Vec<AbilityMasterRow>,
    pub function_groups: IndexMap<i64, Vec<FunctionGroupSlot>>,
    /// `function.csv` id -> `type_id` (11/12/43 are `RecoveryCondition` variants).
    pub functions: IndexMap<i64, i64>,
    pub conditions: IndexMap<i64, ConditionMasterRow>,
    /// `condition_group.csv` group id -> condition ids.
    pub condition_groups: IndexMap<i64, Vec<i64>>,
}

/// Inferred recovery, revive, and cure effects for one item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemEffect {
    pub restores: Option<ItemRestores>,
    pub revive: Option<ItemRevive>,
    pub cures: Vec<String>,
}

/// Returns empty [`ItemMasterTables`], mirroring `EMPTY_ITEM_MASTER_TABLES` in TS.
pub fn empty_item_master_tables() -> ItemMasterTables {
    ItemMasterTables::default()
}

const CURE_FUNCTION_TYPES: [i64; 3] = [11, 12, 43];
const UNIQUE_ABILITY_TYPE: i64 = 505;

/// Parses `Data/Master/item.csv`, keeping rows with a positive integer `id`.
pub fn parse_item_master_csv(csv_text: &str) -> Vec<ItemMasterRow> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            Some(ItemMasterRow {
                id,
                type_id: csv_integer(row.get("type_id").map(String::as_str)),
                battle_effect_asset_id: csv_integer(
                    row.get("battle_effect_asset_id").map(String::as_str),
                ),
                battle_function_group_id: csv_integer(
                    row.get("battle_function_group_id").map(String::as_str),
                ),
                menu_function_group_id: csv_integer(
                    row.get("menu_function_group_id").map(String::as_str),
                ),
                condition_group_id: csv_integer(row.get("condition_group_id").map(String::as_str)),
            })
        })
        .collect()
}

/// Parses `Data/Master/ability.csv`, keeping rows with a positive integer `id`.
pub fn parse_ability_master_csv(csv_text: &str) -> Vec<AbilityMasterRow> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            Some(AbilityMasterRow {
                id,
                type_id: csv_integer(row.get("type_id").map(String::as_str)),
                battle_effect_asset_id: csv_integer(
                    row.get("battle_effect_asset_id").map(String::as_str),
                ),
                battle_function_group_id: csv_integer(
                    row.get("battle_function_group_id").map(String::as_str),
                ),
                menu_function_group_id: csv_integer(
                    row.get("menu_function_group_id").map(String::as_str),
                ),
                process_prog: row
                    .get("process_prog")
                    .map(String::as_str)
                    .unwrap_or("")
                    .trim_matches(is_js_whitespace)
                    .to_owned(),
                data_a: csv_integer(row.get("data_a").map(String::as_str)).unwrap_or(0),
                data_b: csv_integer(row.get("data_b").map(String::as_str)).unwrap_or(0),
                data_c: csv_integer(row.get("data_c").map(String::as_str)).unwrap_or(0),
            })
        })
        .collect()
}

/// Parses `Data/Master/function_group.csv` into an insertion-ordered map of `id -> slots`.
pub fn parse_function_group_csv(csv_text: &str) -> IndexMap<i64, Vec<FunctionGroupSlot>> {
    let mut groups = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let Some(id) = csv_integer(row.get("id").map(String::as_str)).filter(|&id| id > 0) else {
            continue;
        };
        let mut slots = Vec::new();
        for slot in 1..=3 {
            let id_key = format!("function{slot}_id");
            let Some(function_id) =
                csv_integer(row.get(&id_key).map(String::as_str)).filter(|&fid| fid > 0)
            else {
                continue;
            };
            let mut values = Vec::new();
            for value in 1..=3 {
                let value_key = format!("function{slot}_value{value}");
                if let Some(parsed) =
                    csv_integer(row.get(&value_key).map(String::as_str)).filter(|&v| v > 0)
                {
                    values.push(parsed);
                }
            }
            slots.push(FunctionGroupSlot {
                id: function_id,
                values,
            });
        }
        groups.insert(id, slots);
    }
    groups
}

/// Parses `Data/Master/function.csv` into `id -> type_id`.
pub fn parse_function_csv(csv_text: &str) -> IndexMap<i64, i64> {
    let mut functions = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let id = csv_integer(row.get("id").map(String::as_str));
        let type_id = csv_integer(row.get("type_id").map(String::as_str));
        if let (Some(id), Some(type_id)) = (id, type_id)
            && id > 0
        {
            functions.insert(id, type_id);
        }
    }
    functions
}

/// Parses `Data/Master/condition.csv` into `id -> ConditionMasterRow`.
pub fn parse_condition_csv(csv_text: &str) -> IndexMap<i64, ConditionMasterRow> {
    let mut conditions = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let Some(id) = csv_integer(row.get("id").map(String::as_str)).filter(|&id| id > 0) else {
            continue;
        };
        conditions.insert(
            id,
            ConditionMasterRow {
                id,
                condition_type: csv_integer(row.get("condition_type").map(String::as_str)),
                name_key: none_as_null(row.get("mes_id_name").map(String::as_str)),
            },
        );
    }
    conditions
}

/// Parses `Data/Master/condition_group.csv` into `group_id -> condition_ids`.
pub fn parse_condition_group_csv(csv_text: &str) -> IndexMap<i64, Vec<i64>> {
    let mut groups: IndexMap<i64, Vec<i64>> = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let group_id = csv_integer(row.get("group_id").map(String::as_str));
        let condition_id = csv_integer(row.get("condition_id").map(String::as_str));
        if let (Some(group_id), Some(condition_id)) = (group_id, condition_id)
            && group_id > 0
            && condition_id > 0
        {
            groups.entry(group_id).or_default().push(condition_id);
        }
    }
    groups
}

fn localized<'a>(messages: &'a MessageTables, key: Option<&str>) -> Option<&'a str> {
    let key = key?;
    messages
        .zhc
        .get(key)
        .or_else(|| messages.en.get(key))
        .or_else(|| messages.ja.get(key))
        .map(String::as_str)
}

fn add_condition(
    id: i64,
    tables: &ItemMasterTables,
    messages: &MessageTables,
    names: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    if let Some(condition) = tables.conditions.get(&id) {
        if let Some(name) = localized(messages, condition.name_key.as_deref())
            && !seen.contains(name)
        {
            seen.insert(name.to_owned());
            names.push(name.to_owned());
        }
        return;
    }
    if let Some(children) = tables.condition_groups.get(&id) {
        for &child in children {
            add_condition(child, tables, messages, names, seen);
        }
    }
}

fn cure_names(
    group_ids: [Option<i64>; 5],
    tables: &ItemMasterTables,
    messages: &MessageTables,
) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for group_id in group_ids {
        let Some(group_id) = group_id.filter(|&id| id > 0) else {
            continue;
        };
        let Some(slots) = tables.function_groups.get(&group_id) else {
            continue;
        };
        for slot in slots {
            let Some(&type_id) = tables.functions.get(&slot.id) else {
                continue;
            };
            if !CURE_FUNCTION_TYPES.contains(&type_id) {
                continue;
            }
            for &value in &slot.values {
                add_condition(value, tables, messages, &mut names, &mut seen);
            }
        }
    }
    names
}

fn effect_ability<'a>(
    item: &ItemMasterRow,
    abilities: &'a [AbilityMasterRow],
) -> Option<&'a AbilityMasterRow> {
    let mut matched = None;
    for ability in abilities {
        if ability.type_id == Some(UNIQUE_ABILITY_TYPE)
            && ability.battle_effect_asset_id == item.battle_effect_asset_id
            && ability.battle_function_group_id == item.battle_function_group_id
        {
            if matched.is_some() {
                return None;
            }
            matched = Some(ability);
        }
    }
    matched
}

fn recovery_of(ability: &AbilityMasterRow) -> (Option<ItemRestores>, Option<ItemRevive>) {
    match ability.process_prog.as_str() {
        "HEALING_POTION" => {
            // `data_a` is the base and `data_b` the level bracket; the game rounds the bracket up.
            let hp = ability.data_a * (js_round(((ability.data_b + 1) as f64) / 2.0) as i64);
            let restores = (hp > 0).then_some(ItemRestores {
                hp: Some(hp),
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            });
            (restores, None)
        }
        "ETHER" => {
            let mp = floor_div(ability.data_a * ability.data_b, 2);
            let restores = (mp > 0).then_some(ItemRestores {
                hp: None,
                mp: Some(mp),
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            });
            (restores, None)
        }
        "ELIXIR" => {
            let full_hp = (ability.data_a & 1) != 0 || ability.data_a == 4;
            let full_mp = (ability.data_a & 2) != 0 || ability.data_a == 4;
            let restores = (full_hp || full_mp).then_some(ItemRestores {
                hp: None,
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: full_hp.then_some(true),
                full_mp: full_mp.then_some(true),
            });
            (restores, None)
        }
        "CURE_DEAD" | "CURE_DEAD_MP" => {
            let hp_percent = ((ability.data_c as f64) * 100.0) / 16.0;
            let revive = (hp_percent > 0.0).then_some(ItemRevive {
                hp: None,
                hp_percent: Some(hp_percent),
                full_hp: None,
            });
            (None, revive)
        }
        "HEAL_AND_CURE" => {
            let hp = ability.data_b;
            let restores = (hp > 0).then_some(ItemRestores {
                hp: Some(hp),
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            });
            (restores, None)
        }
        _ => (None, None),
    }
}

fn item_effect(
    item: &ItemMasterRow,
    tables: &ItemMasterTables,
    messages: &MessageTables,
) -> ItemEffect {
    let ability = effect_ability(item, &tables.abilities);
    let (restores, revive) = ability.map_or((None, None), recovery_of);
    let cures = cure_names(
        [
            item.condition_group_id,
            item.menu_function_group_id,
            item.battle_function_group_id,
            ability.and_then(|row| row.menu_function_group_id),
            ability.and_then(|row| row.battle_function_group_id),
        ],
        tables,
        messages,
    );
    if restores.is_none() && revive.is_none() && cures.is_empty() {
        return ItemEffect::default();
    }
    ItemEffect {
        restores,
        revive,
        cures,
    }
}

/// Builds a `content.id -> ItemEffect` map. Only `kind == ItemKind::Item` rows use `item.csv`;
/// other kinds stay untouched.
pub fn build_item_effects(
    contents: &[ContentEntry],
    messages: &MessageTables,
    tables: &ItemMasterTables,
) -> IndexMap<i64, ItemEffect> {
    let items_by_id: HashMap<i64, &ItemMasterRow> =
        tables.items.iter().map(|item| (item.id, item)).collect();
    let mut effects = IndexMap::new();
    for content in contents {
        if content.kind != ItemKind::Item {
            continue;
        }
        let Some(type_value) = content.type_value else {
            continue;
        };
        let Some(&item) = items_by_id.get(&type_value) else {
            continue;
        };
        effects.insert(content.id, item_effect(item, tables, messages));
    }
    effects
}

/// Applies the effect map while keeping the three existing name fields untouched.
pub fn apply_item_effects(
    items: &[GameItem],
    effects: &IndexMap<i64, ItemEffect>,
) -> Vec<GameItem> {
    items
        .iter()
        .map(|item| match effects.get(&item.id) {
            None => item.clone(),
            Some(effect) => GameItem {
                id: item.id,
                kind: item.kind,
                type_id: item.type_id,
                type_value: item.type_value,
                name_key: item.name_key.clone(),
                names: item.names.clone(),
                restores: Some(effect.restores.clone()),
                revive: Some(effect.revive.clone()),
                cures: Some(effect.cures.clone()),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::json;

    use super::{
        ItemMasterTables, apply_item_effects, build_item_effects, empty_item_master_tables,
        parse_ability_master_csv, parse_condition_csv, parse_condition_group_csv,
        parse_function_csv, parse_function_group_csv, parse_item_master_csv,
    };
    use crate::export::internal_types::MessageTables;
    use crate::export::messages::{build_items, parse_message_table};
    use crate::export::resources::parse_content_csv;
    use crate::export::types::{ItemRestores, ItemRevive};

    fn fixture_text(rel: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps")
            .join("ff1")
            .join("export")
            .join(rel);
        fs::read_to_string(&path).expect("read fixture file")
    }

    #[test]
    fn fixture_master_tables_infer_potion_recovery_and_poison_cure() {
        let messages = MessageTables {
            ja: parse_message_table(&fixture_text("Data/Message/system_ja.txt")),
            en: parse_message_table(&fixture_text("Data/Message/system_en.txt")),
            zhc: parse_message_table(&fixture_text("Data/Message/system_zhc.txt")),
        };
        let contents = parse_content_csv(&fixture_text("Data/Master/content.csv"));
        let tables = ItemMasterTables {
            items: parse_item_master_csv(&fixture_text("Data/Master/item.csv")),
            abilities: parse_ability_master_csv(&fixture_text("Data/Master/ability.csv")),
            function_groups: parse_function_group_csv(&fixture_text(
                "Data/Master/function_group.csv",
            )),
            functions: parse_function_csv(&fixture_text("Data/Master/function.csv")),
            conditions: parse_condition_csv(&fixture_text("Data/Master/condition.csv")),
            condition_groups: parse_condition_group_csv(""),
        };

        let items = apply_item_effects(
            &build_items(&contents, &messages),
            &build_item_effects(&contents, &messages, &tables),
        );
        assert_eq!(items.len(), 3);
        let potion = items
            .iter()
            .find(|item| item.id == 102)
            .expect("potion item 102");
        assert_eq!(
            potion.restores,
            Some(Some(ItemRestores {
                hp: Some(12),
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            }))
        );
        assert_eq!(potion.revive, Some(None));
        assert_eq!(potion.cures, Some(vec!["测试毒".to_owned()]));

        // Non-item entries stay untouched.
        let sword = items
            .iter()
            .find(|item| item.id == 101)
            .expect("weapon item 101");
        assert_eq!(sword.restores, Some(None));
        assert_eq!(sword.cures, Some(Vec::new()));
    }

    #[test]
    fn recovery_variants_cover_ether_elixir_revive_heal_and_cure_and_condition_groups() {
        let messages = MessageTables {
            ja: parse_message_table("COND_A\t毒JA\nCOND_B\t暗闇JA\n"),
            en: parse_message_table("COND_B\tBlind\n"),
            zhc: parse_message_table("COND_A\t中毒\n"),
        };
        let contents = parse_content_csv(concat!(
            "id,mes_id_name,type_id,type_value\n",
            "1,ITEM_ETHER,1,10\n",
            "2,ITEM_ELIXIR,1,11\n",
            "3,ITEM_HP_FULL,1,12\n",
            "4,ITEM_PHOENIX,1,13\n",
            "5,ITEM_HEAL_CURE,1,14\n",
            "6,ITEM_AMBIGUOUS,1,15\n",
        ));
        let tables = ItemMasterTables {
            items: parse_item_master_csv(concat!(
                "id,type_id,battle_effect_asset_id,battle_function_group_id,menu_function_group_id,condition_group_id\n",
                "10,1,100,23,24,0\n",
                "11,1,101,23,24,0\n",
                "12,1,102,23,24,0\n",
                "13,1,103,23,24,0\n",
                "14,1,104,23,24,50\n",
                "15,1,105,23,24,0\n",
            )),
            abilities: parse_ability_master_csv(concat!(
                "id,type_id,battle_effect_asset_id,battle_function_group_id,menu_function_group_id,process_prog,data_a,data_b,data_c\n",
                "1,505,100,23,24,ETHER,5,5,0\n",
                "2,505,101,23,24,ELIXIR,4,0,0\n",
                "3,505,102,23,24,ELIXIR,1,0,0\n",
                "4,505,103,23,24,CURE_DEAD,0,0,2\n",
                "5,505,104,23,24,HEAL_AND_CURE,0,150,0\n",
                "6,505,105,23,24,HEALING_POTION,10,1,0\n",
                "7,505,105,23,24,HEALING_POTION,20,1,0\n",
            )),
            function_groups: parse_function_group_csv(concat!(
                "id,function1_id,function1_value1,function1_value2\n",
                "50,200,900,1\n",
            )),
            functions: parse_function_csv("id,type_id\n200,43\n"),
            conditions: parse_condition_csv(
                "id,condition_type,mes_id_name\n1,1,COND_A\n2,2,COND_B\n",
            ),
            condition_groups: parse_condition_group_csv("group_id,condition_id\n900,1\n900,2\n"),
        };

        let effects = build_item_effects(&contents, &messages, &tables);
        assert_eq!(
            effects
                .get(&1)
                .and_then(|e| e.restores.as_ref())
                .and_then(|r| r.mp),
            Some(12)
        );

        let elixir_json = serde_json::to_value(effects.get(&2).expect("elixir")).expect("json");
        assert_eq!(
            elixir_json,
            json!({ "restores": { "fullHp": true, "fullMp": true }, "revive": null, "cures": [] })
        );

        let hp_full_json = serde_json::to_value(effects.get(&3).expect("hp_full")).expect("json");
        assert_eq!(
            hp_full_json,
            json!({ "restores": { "fullHp": true }, "revive": null, "cures": [] })
        );

        assert_eq!(
            effects.get(&4).and_then(|e| e.revive.clone()),
            Some(ItemRevive {
                hp: None,
                hp_percent: Some(12.5),
                full_hp: None,
            })
        );

        let heal_cure = effects.get(&5).expect("heal and cure");
        assert_eq!(heal_cure.restores.as_ref().and_then(|r| r.hp), Some(150));
        assert_eq!(heal_cure.cures, vec!["中毒".to_owned(), "Blind".to_owned()]);

        // Multiple matching abilities leave effect unknown (empty).
        let ambiguous = effects.get(&6).expect("ambiguous");
        assert_eq!(ambiguous.restores, None);
        assert_eq!(ambiguous.revive, None);
        assert!(ambiguous.cures.is_empty());

        assert!(empty_item_master_tables().items.is_empty());
    }
}
