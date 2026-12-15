//! Narrow the seven bridge `export` tables documented in `bridge/README.md` (M2c,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/static.ts`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::export::csv::f64_as_i64_if_integer;
use crate::shared::{list, num, record, records, text};

use super::types::{
    CellTuple, EncounterRow, EncounterScope, ItemRestores, ItemRevive, MagicRow, MonsterDropRow,
    MonsterMoveRow, MonsterRow, ShopProductRow, ShopRow, StaticItemRow, StaticMapRow, TreasureRow,
};

/// One of the seven bridge `export` static table names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StaticTable {
    Encounters,
    Items,
    Magic,
    Maps,
    Monsters,
    Shops,
    Treasures,
}

/// Ordered list of the seven bridge static tables, matching `STATIC_TABLES` in
/// `src/data/query/static.ts`.
pub const STATIC_TABLES: [StaticTable; 7] = [
    StaticTable::Encounters,
    StaticTable::Items,
    StaticTable::Magic,
    StaticTable::Maps,
    StaticTable::Monsters,
    StaticTable::Shops,
    StaticTable::Treasures,
];

impl StaticTable {
    /// Returns the canonical file basename / `table` field matching TypeScript `StaticTable`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Encounters => "encounters",
            Self::Items => "items",
            Self::Magic => "magic",
            Self::Maps => "maps",
            Self::Monsters => "monsters",
            Self::Shops => "shops",
            Self::Treasures => "treasures",
        }
    }
}

/// All seven parsed bridge static tables for one title.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticTables {
    pub encounters: Vec<EncounterRow>,
    pub items: Vec<StaticItemRow>,
    pub magic: Vec<MagicRow>,
    pub maps: Vec<StaticMapRow>,
    pub monsters: Vec<MonsterRow>,
    pub shops: Vec<ShopRow>,
    pub treasures: Vec<TreasureRow>,
}

fn i64_or_none(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;
    if let Some(integer) = number.as_i64() {
        Some(integer)
    } else if let Some(unsigned) = number.as_u64() {
        i64::try_from(unsigned).ok()
    } else {
        number.as_f64().and_then(f64_as_i64_if_integer)
    }
}

fn f64_or_none(value: Option<&Value>) -> Option<f64> {
    value.and_then(num)
}

fn text_or_none(value: Option<&Value>) -> Option<String> {
    value.and_then(text).map(str::to_owned)
}

fn bool_or_none(value: Option<&Value>) -> Option<bool> {
    value.and_then(Value::as_bool)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .map(list)
        .unwrap_or(&[])
        .iter()
        .filter_map(text)
        .map(str::to_owned)
        .collect()
}

fn numbers(value: Option<&Value>) -> Vec<i64> {
    value
        .map(list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|item| i64_or_none(Some(item)))
        .collect()
}

fn cell(value: Option<&Value>) -> Option<CellTuple> {
    let items = value?.as_array()?;
    let x = i64_or_none(items.first())?;
    let y = i64_or_none(items.get(1))?;
    Some([x, y])
}

fn drops(value: Option<&Value>) -> Vec<MonsterDropRow> {
    let Some(value) = value else {
        return Vec::new();
    };
    records(value)
        .into_iter()
        .map(|row| MonsterDropRow {
            item_id: i64_or_none(row.get("itemId")),
            name: text_or_none(row.get("name")),
            rate: f64_or_none(row.get("rate")),
        })
        .collect()
}

fn parse_move(value: &Value) -> MonsterMoveRow {
    let row = record(value);
    MonsterMoveRow {
        ability_id: i64_or_none(row.get("abilityId")),
        name: text_or_none(row.get("name")),
        blue_magic: bool_or_none(row.get("blueMagic")),
        conditions: strings(row.get("conditions")),
        rate: f64_or_none(row.get("rate")),
    }
}

/// Narrows bridge `maps.json` rows, dropping entries without a numeric `id`.
pub fn parse_static_maps(value: &Value) -> Vec<StaticMapRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let id = i64_or_none(row.get("id"))?;
            Some(StaticMapRow {
                id,
                name: text_or_none(row.get("name")),
                area_id: i64_or_none(row.get("areaId")),
                area_name: text_or_none(row.get("areaName")),
                area_type: text_or_none(row.get("areaType")),
            })
        })
        .collect()
}

/// Narrows bridge `monsters.json` rows, dropping entries without a numeric `id`.
pub fn parse_static_monsters(value: &Value) -> Vec<MonsterRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let id = i64_or_none(row.get("id"))?;
            let moves = row
                .get("moves")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(parse_move).collect());
            Some(MonsterRow {
                id,
                name: text_or_none(row.get("name")),
                book_id: i64_or_none(row.get("bookId")),
                level: i64_or_none(row.get("level")),
                hp: i64_or_none(row.get("hp")),
                mp: i64_or_none(row.get("mp")),
                weak: strings(row.get("weak")),
                absorb: strings(row.get("absorb")),
                nullify: strings(row.get("nullify")),
                status_immune: strings(row.get("statusImmune")),
                drops: drops(row.get("drops")),
                steal: drops(row.get("steal")),
                boss: bool_or_none(row.get("boss")),
                script_id: text_or_none(row.get("scriptId")),
                moves,
            })
        })
        .collect()
}

/// Narrows bridge `encounters.json` rows, dropping entries without a numeric `groupId`.
pub fn parse_static_encounters(value: &Value) -> Vec<EncounterRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let group_id = i64_or_none(row.get("groupId"))?;
            let scope = match row.get("scope").and_then(text) {
                Some("map") => Some(EncounterScope::Map),
                Some("area") => Some(EncounterScope::Area),
                _ => None,
            };
            Some(EncounterRow {
                scope,
                map_id: i64_or_none(row.get("mapId")),
                area_id: i64_or_none(row.get("areaId")),
                group_id,
                weight: i64_or_none(row.get("weight")),
                monster_ids: numbers(row.get("monsterIds")),
            })
        })
        .collect()
}

/// Narrows bridge `treasures.json` rows, retaining rows whose `id` is `null` (matching TS).
pub fn parse_static_treasures(value: &Value) -> Vec<TreasureRow> {
    records(value)
        .into_iter()
        .map(|row| TreasureRow {
            id: i64_or_none(row.get("id")),
            area_id: i64_or_none(row.get("areaId")),
            map_id: i64_or_none(row.get("mapId")),
            cell: cell(row.get("cell")),
            hidden: bool_or_none(row.get("hidden")),
            content_id: i64_or_none(row.get("contentId")),
            content_name: text_or_none(row.get("contentName")),
            count: i64_or_none(row.get("count")),
            flag: text_or_none(row.get("flag")),
        })
        .collect()
}

fn products(value: Option<&Value>) -> Vec<ShopProductRow> {
    let Some(value) = value else {
        return Vec::new();
    };
    records(value)
        .into_iter()
        .map(|row| ShopProductRow {
            item_id: i64_or_none(row.get("itemId")),
            name: text_or_none(row.get("name")),
            price: i64_or_none(row.get("price")),
        })
        .collect()
}

/// Narrows bridge `shops.json` rows, dropping entries without a numeric `id`.
pub fn parse_static_shops(value: &Value) -> Vec<ShopRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let id = i64_or_none(row.get("id"))?;
            Some(ShopRow {
                id,
                map_id: i64_or_none(row.get("mapId")),
                area_name: text_or_none(row.get("areaName")),
                kind: text_or_none(row.get("kind")),
                products: products(row.get("products")),
            })
        })
        .collect()
}

fn restores(value: Option<&Value>) -> Option<ItemRestores> {
    let obj = value?.as_object()?;
    let hp = i64_or_none(obj.get("hp"));
    let mp = i64_or_none(obj.get("mp"));
    let hp_percent = f64_or_none(obj.get("hpPercent"));
    let mp_percent = f64_or_none(obj.get("mpPercent"));
    let full_hp = bool_or_none(obj.get("fullHp"));
    let full_mp = bool_or_none(obj.get("fullMp"));
    if hp.is_none()
        && mp.is_none()
        && hp_percent.is_none()
        && mp_percent.is_none()
        && full_hp.is_none()
        && full_mp.is_none()
    {
        return None;
    }
    Some(ItemRestores {
        hp,
        mp,
        hp_percent,
        mp_percent,
        full_hp,
        full_mp,
    })
}

fn revive(value: Option<&Value>) -> Option<ItemRevive> {
    let obj = value?.as_object()?;
    let hp = i64_or_none(obj.get("hp"));
    let hp_percent = f64_or_none(obj.get("hpPercent"));
    let full_hp = bool_or_none(obj.get("fullHp"));
    if hp.is_none() && hp_percent.is_none() && full_hp.is_none() {
        return None;
    }
    Some(ItemRevive {
        hp,
        hp_percent,
        full_hp,
    })
}

/// Narrows bridge `items.json` rows, dropping entries without a numeric `id`.
pub fn parse_static_items(value: &Value) -> Vec<StaticItemRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let id = i64_or_none(row.get("id"))?;
            Some(StaticItemRow {
                id,
                name: text_or_none(row.get("name")),
                kind: text_or_none(row.get("kind")),
                price: i64_or_none(row.get("price")),
                cures: strings(row.get("cures")),
                restores: restores(row.get("restores")),
                revive: revive(row.get("revive")),
            })
        })
        .collect()
}

/// Narrows bridge `magic.json` rows, dropping entries without a numeric `id`.
pub fn parse_static_magic(value: &Value) -> Vec<MagicRow> {
    records(value)
        .into_iter()
        .filter_map(|row| {
            let id = i64_or_none(row.get("id"))?;
            Some(MagicRow {
                id,
                name: text_or_none(row.get("name")),
                school: text_or_none(row.get("school")),
                mp: i64_or_none(row.get("mp")),
                cures: strings(row.get("cures")),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::export::types::{ItemRestores, ItemRevive};
    use crate::query::types::{
        EncounterRow, EncounterScope, MagicRow, MonsterDropRow, MonsterMoveRow, MonsterRow,
        ShopProductRow, ShopRow, StaticItemRow, StaticMapRow, TreasureRow,
    };

    use super::{
        STATIC_TABLES, StaticTable, parse_static_encounters, parse_static_items,
        parse_static_magic, parse_static_maps, parse_static_monsters, parse_static_shops,
        parse_static_treasures,
    };

    #[test]
    fn static_table_names_match_ts_order() {
        let names: Vec<&str> = STATIC_TABLES.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "encounters",
                "items",
                "magic",
                "maps",
                "monsters",
                "shops",
                "treasures",
            ]
        );
        assert_eq!(StaticTable::Maps.as_str(), "maps");
    }

    #[test]
    fn parse_static_tables_narrow_fields_and_preserve_ts_edge_cases() {
        let maps = parse_static_maps(&json!([
            { "id": 1, "name": "Map_1", "areaId": 10, "areaName": "镇", "areaType": "1" },
            { "id": "2", "name": "ignored string id" },
            null,
        ]));
        assert_eq!(
            maps,
            vec![StaticMapRow {
                id: 1,
                name: Some("Map_1".to_owned()),
                area_id: Some(10),
                area_name: Some("镇".to_owned()),
                area_type: Some("1".to_owned()),
            }]
        );

        let monsters = parse_static_monsters(&json!([
            {
                "id": 51,
                "name": "测试怪",
                "bookId": 501,
                "level": 4,
                "hp": 30,
                "mp": 5,
                "weak": ["火", 123],
                "absorb": [],
                "nullify": null,
                "statusImmune": ["中毒"],
                "drops": [{ "itemId": 10, "name": "药水", "rate": 30 }, "ignored"],
                "steal": [{ "itemId": 20, "name": "剑", "rate": null }],
                "boss": true,
                "scriptId": "2",
                "moves": [
                    {
                        "abilityId": 9,
                        "name": "吐息",
                        "blueMagic": true,
                        "conditions": ["中毒"],
                        "rate": 33.333
                    },
                    "non-object becomes null move"
                ]
            },
            { "name": "missing id" }
        ]));
        assert_eq!(
            monsters,
            vec![MonsterRow {
                id: 51,
                name: Some("测试怪".to_owned()),
                book_id: Some(501),
                level: Some(4),
                hp: Some(30),
                mp: Some(5),
                weak: vec!["火".to_owned()],
                absorb: Vec::new(),
                nullify: Vec::new(),
                status_immune: vec!["中毒".to_owned()],
                drops: vec![MonsterDropRow {
                    item_id: Some(10),
                    name: Some("药水".to_owned()),
                    rate: Some(30.0),
                }],
                steal: vec![MonsterDropRow {
                    item_id: Some(20),
                    name: Some("剑".to_owned()),
                    rate: None,
                }],
                boss: Some(true),
                script_id: Some("2".to_owned()),
                moves: Some(vec![
                    MonsterMoveRow {
                        ability_id: Some(9),
                        name: Some("吐息".to_owned()),
                        blue_magic: Some(true),
                        conditions: vec!["中毒".to_owned()],
                        rate: Some(33.333),
                    },
                    MonsterMoveRow {
                        ability_id: None,
                        name: None,
                        blue_magic: None,
                        conditions: Vec::new(),
                        rate: None,
                    },
                ]),
            }]
        );

        let encounters = parse_static_encounters(&json!([
            {
                "scope": "map",
                "mapId": 1,
                "areaId": null,
                "groupId": 700,
                "weight": 100,
                "monsterIds": [50, "bad", 51]
            },
            {
                "scope": "other",
                "mapId": null,
                "areaId": 10,
                "groupId": 701,
                "weight": null,
                "monsterIds": []
            },
            { "scope": "area" }
        ]));
        assert_eq!(
            encounters,
            vec![
                EncounterRow {
                    scope: Some(EncounterScope::Map),
                    map_id: Some(1),
                    area_id: None,
                    group_id: 700,
                    weight: Some(100),
                    monster_ids: vec![50, 51],
                },
                EncounterRow {
                    scope: None,
                    map_id: None,
                    area_id: Some(10),
                    group_id: 701,
                    weight: None,
                    monster_ids: Vec::new(),
                },
            ]
        );

        let treasures = parse_static_treasures(&json!([
            {
                "id": null,
                "areaId": 1,
                "mapId": null,
                "cell": [3, 4],
                "hidden": false,
                "contentId": 10,
                "contentName": "药水",
                "count": 2,
                "flag": "11"
            },
            { "cell": [1, "bad"] }
        ]));
        assert_eq!(
            treasures,
            vec![
                TreasureRow {
                    id: None,
                    area_id: Some(1),
                    map_id: None,
                    cell: Some([3, 4]),
                    hidden: Some(false),
                    content_id: Some(10),
                    content_name: Some("药水".to_owned()),
                    count: Some(2),
                    flag: Some("11".to_owned()),
                },
                TreasureRow {
                    id: None,
                    area_id: None,
                    map_id: None,
                    cell: None,
                    hidden: None,
                    content_id: None,
                    content_name: None,
                    count: None,
                    flag: None,
                },
            ]
        );

        let shops = parse_static_shops(&json!([
            {
                "id": 100,
                "mapId": 2,
                "areaName": "商店",
                "kind": "Item",
                "products": [{ "itemId": 10, "name": "药水", "price": 30 }]
            }
        ]));
        assert_eq!(
            shops,
            vec![ShopRow {
                id: 100,
                map_id: Some(2),
                area_name: Some("商店".to_owned()),
                kind: Some("Item".to_owned()),
                products: vec![ShopProductRow {
                    item_id: Some(10),
                    name: Some("药水".to_owned()),
                    price: Some(30),
                }],
            }]
        );

        let items = parse_static_items(&json!([
            {
                "id": 10,
                "name": "药水",
                "kind": "Item",
                "price": 30,
                "cures": ["毒"],
                "restores": { "hp": 100, "fullHp": false },
                "revive": { "hpPercent": 25 }
            },
            {
                "id": 20,
                "name": "剑",
                "kind": "Weapon",
                "price": 120,
                "cures": [],
                "restores": {},
                "revive": {}
            }
        ]));
        assert_eq!(
            items,
            vec![
                StaticItemRow {
                    id: 10,
                    name: Some("药水".to_owned()),
                    kind: Some("Item".to_owned()),
                    price: Some(30),
                    cures: vec!["毒".to_owned()],
                    restores: Some(ItemRestores {
                        hp: Some(100),
                        mp: None,
                        hp_percent: None,
                        mp_percent: None,
                        full_hp: Some(false),
                        full_mp: None,
                    }),
                    revive: Some(ItemRevive {
                        hp: None,
                        hp_percent: Some(25.0),
                        full_hp: None,
                    }),
                },
                StaticItemRow {
                    id: 20,
                    name: Some("剑".to_owned()),
                    kind: Some("Weapon".to_owned()),
                    price: Some(120),
                    cures: Vec::new(),
                    restores: None,
                    revive: None,
                },
            ]
        );

        let magic = parse_static_magic(&json!([
            { "id": 900, "name": null, "school": "白", "mp": 4, "cures": ["毒"] }
        ]));
        assert_eq!(
            magic,
            vec![MagicRow {
                id: 900,
                name: None,
                school: Some("白".to_owned()),
                mp: Some(4),
                cures: vec!["毒".to_owned()],
            }]
        );
    }
}
