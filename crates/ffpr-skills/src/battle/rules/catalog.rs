//! Items and spells by their data ids (task 66). Rules carry content/ability ids and use
//! localized names only for display and menu keys.
//!
//! [`catalog_from_data`] builds a [`BattleCatalog`] from a loaded [`GameData`].
//! [`default_catalog`] provides the small FF5 set that default rule tables depend on without
//! loading game data.
//!
//! Corresponds to `src/skills/battle/rules/catalog.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use ffpr_data::{GameData, ItemKind, ItemRestores, MagicRow, TrilingualNames};
use serde::{Deserialize, Serialize};

/// What using an item does in battle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemEffect {
    Heal,
    Ether,
    Elixir,
    Revive,
    Cure,
}

/// What casting a magic spell does in battle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MagicEffect {
    Heal,
    Revive,
    Cure,
    Haste,
}

/// One item entry in a [`BattleCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub id: i64,
    pub names: TrilingualNames,
    /// What using it does in battle, strongest meaning first where several apply.
    pub effects: Vec<ItemEffect>,
    /// Ailments it removes, in the game's own words (e.g. `Poison` / `毒`, ...).
    pub cures: Vec<String>,
    /// Larger restores more HP or MP; used to pick the strongest held healing item.
    pub power: i64,
}

/// One magic entry in a [`BattleCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogMagic {
    pub id: i64,
    pub names: TrilingualNames,
    pub effects: Vec<MagicEffect>,
    pub cures: Vec<String>,
    pub power: i64,
}

/// Empty trilingual name set (`{ ja: null, en: null, zhc: null }`).
pub const NO_NAMES: TrilingualNames = TrilingualNames {
    ja: None,
    en: None,
    zhc: None,
};

fn names_of(ja: Option<&str>, en: Option<&str>, zhc: Option<&str>) -> TrilingualNames {
    TrilingualNames {
        ja: ja.map(str::to_owned),
        en: en.map(str::to_owned),
        zhc: zhc.map(str::to_owned),
    }
}

fn all_names(names: &TrilingualNames) -> Vec<&str> {
    [
        names.ja.as_deref(),
        names.en.as_deref(),
        names.zhc.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|name| !name.is_empty())
    .collect()
}

/// One item or spell lookup; names are display aliases, ids are the truth.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BattleCatalog {
    items_by_id: BTreeMap<i64, CatalogItem>,
    items_by_name: BTreeMap<String, CatalogItem>,
    magic_by_id: BTreeMap<i64, CatalogMagic>,
    magic_by_name: BTreeMap<String, CatalogMagic>,
}

impl BattleCatalog {
    /// Builds a lookup catalog from item and magic lists. When duplicate ids or names appear, the
    /// first entry wins, matching TypeScript `BattleCatalog`.
    pub fn new(items: Vec<CatalogItem>, magic: Vec<CatalogMagic>) -> Self {
        let mut items_by_id = BTreeMap::new();
        let mut items_by_name = BTreeMap::new();
        for item in items {
            let names: Vec<String> = all_names(&item.names)
                .into_iter()
                .map(str::to_owned)
                .collect();
            items_by_id.entry(item.id).or_insert_with(|| item.clone());
            for name in names {
                items_by_name.entry(name).or_insert_with(|| item.clone());
            }
        }
        let mut magic_by_id = BTreeMap::new();
        let mut magic_by_name = BTreeMap::new();
        for spell in magic {
            let names: Vec<String> = all_names(&spell.names)
                .into_iter()
                .map(str::to_owned)
                .collect();
            magic_by_id.entry(spell.id).or_insert_with(|| spell.clone());
            for name in names {
                magic_by_name.entry(name).or_insert_with(|| spell.clone());
            }
        }
        Self {
            items_by_id,
            items_by_name,
            magic_by_id,
            magic_by_name,
        }
    }

    pub fn item(&self, id: i64) -> Option<&CatalogItem> {
        self.items_by_id.get(&id)
    }

    pub fn item_by_name(&self, name: &str) -> Option<&CatalogItem> {
        self.items_by_name.get(name.trim())
    }

    pub fn magic(&self, id: i64) -> Option<&CatalogMagic> {
        self.magic_by_id.get(&id)
    }

    pub fn magic_by_name(&self, name: &str) -> Option<&CatalogMagic> {
        self.magic_by_name.get(name.trim())
    }

    /// Items carrying `effect`, strongest `power` first, tie-broken by ascending `id`.
    pub fn items_with(&self, effect: ItemEffect) -> Vec<&CatalogItem> {
        let mut out: Vec<&CatalogItem> = self
            .items_by_id
            .values()
            .filter(|item| item.effects.contains(&effect))
            .collect();
        out.sort_by(|left, right| {
            right
                .power
                .cmp(&left.power)
                .then_with(|| left.id.cmp(&right.id))
        });
        out
    }

    /// Spells carrying `effect`, strongest `power` first, tie-broken by ascending `id`.
    pub fn magic_with(&self, effect: MagicEffect) -> Vec<&CatalogMagic> {
        let mut out: Vec<&CatalogMagic> = self
            .magic_by_id
            .values()
            .filter(|spell| spell.effects.contains(&effect))
            .collect();
        out.sort_by(|left, right| {
            right
                .power
                .cmp(&left.power)
                .then_with(|| left.id.cmp(&right.id))
        });
        out
    }
}

// FF5's content type value on the item rows: 1/2 restore HP, 3 revives, 4 restores MP and 13 is
// an Elixir. The numbers come from the exported content/static tables, not from a name.
fn base_item_effects(type_value: Option<i64>) -> &'static [ItemEffect] {
    match type_value {
        Some(1 | 2) => &[ItemEffect::Heal],
        Some(3) => &[ItemEffect::Revive],
        Some(4) => &[ItemEffect::Ether],
        Some(13) => &[ItemEffect::Elixir],
        _ => &[],
    }
}

// FF5 magic ability ids the default tables use. These are the ids the battle menu reports for a
// spell slot, so a Japanese or Chinese client still presses the same slot.
fn magic_effect_entry(id: i64) -> Option<(&'static [MagicEffect], i64)> {
    match id {
        108 => Some((&[MagicEffect::Heal], 1)),
        114 => Some((&[MagicEffect::Heal], 2)),
        120 => Some((&[MagicEffect::Heal], 3)),
        115 => Some((&[MagicEffect::Revive], 1)),
        123 => Some((&[MagicEffect::Revive], 2)),
        110 => Some((&[MagicEffect::Cure], 1)),
        119 => Some((&[MagicEffect::Cure], 2)),
        148 => Some((&[MagicEffect::Haste], 1)),
        _ => None,
    }
}

fn item_power(restores: Option<&ItemRestores>) -> i64 {
    restores.map_or(0, |r| r.hp.unwrap_or(0) + r.mp.unwrap_or(0))
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn item_effects(
    type_value: Option<i64>,
    cures: &[String],
    restores: Option<&ItemRestores>,
) -> Vec<ItemEffect> {
    let mut effects = Vec::new();
    for &effect in base_item_effects(type_value) {
        push_unique(&mut effects, effect);
    }
    if !cures.is_empty() {
        push_unique(&mut effects, ItemEffect::Cure);
    }
    if restores.and_then(|r| r.hp).unwrap_or(0) > 0 {
        push_unique(&mut effects, ItemEffect::Heal);
    }
    if restores.and_then(|r| r.mp).unwrap_or(0) > 0 {
        push_unique(&mut effects, ItemEffect::Ether);
    }
    effects
}

/// Builds a data-backed [`BattleCatalog`] from a loaded [`GameData`].
///
/// Item rows carry all three names and effect fields; magic names come from the same content
/// export, falling back to the static magic table. A row without a known effect still resolves by
/// id and name, so callers can display it and the fallback can recognise old plans.
pub fn catalog_from_data(data: &GameData) -> BattleCatalog {
    let mut magic_rows_by_id: BTreeMap<i64, &MagicRow> = BTreeMap::new();
    for row in &data.magic {
        magic_rows_by_id.insert(row.id, row);
    }

    let mut items = Vec::new();
    let mut magic: Vec<CatalogMagic> = Vec::new();

    for item in &data.items {
        if item.kind == ItemKind::Item {
            let restores = item.restores.as_ref();
            items.push(CatalogItem {
                id: item.id,
                names: item.names.clone(),
                effects: item_effects(item.type_value, &item.cures, restores),
                cures: item.cures.clone(),
                power: item_power(restores),
            });
            continue;
        }
        if item.kind != ItemKind::Magic {
            continue;
        }
        let effect = magic_effect_entry(item.id);
        let row = magic_rows_by_id.get(&item.id).copied();
        let names = if !all_names(&item.names).is_empty() {
            item.names.clone()
        } else {
            TrilingualNames {
                ja: None,
                en: None,
                zhc: row.and_then(|r| r.name.clone()),
            }
        };
        magic.push(CatalogMagic {
            id: item.id,
            names,
            effects: effect.map(|(e, _)| e.to_vec()).unwrap_or_default(),
            cures: row.map(|r| r.cures.clone()).unwrap_or_default(),
            power: effect.map_or(0, |(_, p)| p),
        });
    }

    // A static magic row that is not in the content export still has an id, name and cures.
    for row in &data.magic {
        if magic.iter().any(|spell| spell.id == row.id) {
            continue;
        }
        let effect = magic_effect_entry(row.id);
        magic.push(CatalogMagic {
            id: row.id,
            names: names_of(None, None, row.name.as_deref()),
            effects: effect.map(|(e, _)| e.to_vec()).unwrap_or_default(),
            cures: row.cures.clone(),
            power: effect.map_or(0, |(_, p)| p),
        });
    }

    BattleCatalog::new(items, magic)
}

fn default_items() -> Vec<CatalogItem> {
    vec![
        CatalogItem {
            id: 2,
            names: names_of(Some("ポーション"), Some("Potion"), Some("恢复药")),
            effects: vec![ItemEffect::Heal],
            cures: vec![],
            power: 1,
        },
        CatalogItem {
            id: 3,
            names: names_of(
                Some("ハイポーション"),
                Some("Hi-Potion"),
                Some("高级恢复药"),
            ),
            effects: vec![ItemEffect::Heal],
            cures: vec![],
            power: 2,
        },
        CatalogItem {
            id: 4,
            names: names_of(
                Some("フェニックスの尾"),
                Some("Phoenix Down"),
                Some("不死鸟之尾"),
            ),
            effects: vec![ItemEffect::Revive],
            cures: vec![],
            power: 1,
        },
        CatalogItem {
            id: 5,
            names: names_of(Some("エーテル"), Some("Ether"), Some("以太药")),
            effects: vec![ItemEffect::Ether],
            cures: vec![],
            power: 1,
        },
        CatalogItem {
            id: 6,
            names: names_of(Some("毒消し"), Some("Antidote"), Some("解毒药")),
            effects: vec![ItemEffect::Cure],
            cures: vec!["毒".to_owned(), "Poison".to_owned()],
            power: 1,
        },
        CatalogItem {
            id: 7,
            names: names_of(Some("目薬"), Some("Eye Drops"), Some("眼药")),
            effects: vec![ItemEffect::Cure],
            cures: vec!["黑暗".to_owned(), "Blind".to_owned()],
            power: 1,
        },
        CatalogItem {
            id: 8,
            names: names_of(Some("金の針"), Some("Gold Needle"), Some("金针")),
            effects: vec![ItemEffect::Cure],
            cures: vec!["石化".to_owned(), "Mineralization".to_owned()],
            power: 1,
        },
        CatalogItem {
            id: 9,
            names: names_of(
                Some("乙女のキッス"),
                Some("Maiden's Kiss"),
                Some("少女之吻"),
            ),
            effects: vec![ItemEffect::Cure],
            cures: vec!["青蛙".to_owned(), "Frog".to_owned()],
            power: 1,
        },
        CatalogItem {
            id: 10,
            names: names_of(Some("うちでのこづち"), Some("Mallet"), Some("万宝槌")),
            effects: vec![ItemEffect::Cure],
            cures: vec!["迷你".to_owned(), "Child".to_owned()],
            power: 1,
        },
        CatalogItem {
            id: 12,
            names: names_of(Some("テント"), Some("Tent"), Some("帐篷")),
            effects: vec![],
            cures: vec![],
            power: 1,
        },
        CatalogItem {
            id: 13,
            names: names_of(Some("コテージ"), Some("Cottage"), Some("小屋")),
            effects: vec![],
            cures: vec![],
            power: 1,
        },
        CatalogItem {
            id: 14,
            names: names_of(Some("エリクサー"), Some("Elixir"), Some("圣灵药")),
            effects: vec![ItemEffect::Elixir],
            cures: vec![],
            power: 1,
        },
    ]
}

fn default_magic() -> Vec<CatalogMagic> {
    vec![
        CatalogMagic {
            id: 108,
            names: names_of(Some("ケアル"), Some("Cure"), Some("治疗")),
            effects: vec![MagicEffect::Heal],
            cures: vec![],
            power: 1,
        },
        CatalogMagic {
            id: 114,
            names: names_of(Some("ケアルラ"), Some("Cura"), Some("救疗")),
            effects: vec![MagicEffect::Heal],
            cures: vec![],
            power: 2,
        },
        CatalogMagic {
            id: 120,
            names: names_of(Some("ケアルガ"), Some("Curaga"), Some("愈疗")),
            effects: vec![MagicEffect::Heal],
            cures: vec![],
            power: 3,
        },
        CatalogMagic {
            id: 115,
            names: names_of(Some("レイズ"), Some("Raise"), Some("复活")),
            effects: vec![MagicEffect::Revive],
            cures: vec![],
            power: 1,
        },
        CatalogMagic {
            id: 123,
            names: names_of(Some("アレイズ"), Some("Arise"), Some("完全复活")),
            effects: vec![MagicEffect::Revive],
            cures: vec![],
            power: 2,
        },
        CatalogMagic {
            id: 110,
            names: names_of(Some("ポイゾナ"), Some("Poisona"), Some("解毒")),
            effects: vec![MagicEffect::Cure],
            cures: vec!["毒".to_owned(), "Poison".to_owned()],
            power: 1,
        },
        CatalogMagic {
            id: 119,
            names: names_of(Some("エスナ"), Some("Esuna"), Some("康复")),
            effects: vec![MagicEffect::Cure],
            cures: vec![
                "毒".to_owned(),
                "沉默".to_owned(),
                "睡眠".to_owned(),
                "麻痹".to_owned(),
                "黑暗".to_owned(),
                "石化".to_owned(),
                "混乱".to_owned(),
                "迷你".to_owned(),
                "青蛙".to_owned(),
                "老化".to_owned(),
            ],
            power: 2,
        },
        CatalogMagic {
            id: 148,
            names: names_of(Some("ヘイスト"), Some("Haste"), Some("加速")),
            effects: vec![MagicEffect::Haste],
            cures: vec![],
            power: 1,
        },
    ]
}

/// Returns the cached FF5 catalog that default rule tables are built from.
pub fn default_catalog() -> &'static BattleCatalog {
    static CACHED_DEFAULT: OnceLock<BattleCatalog> = OnceLock::new();
    CACHED_DEFAULT.get_or_init(|| BattleCatalog::new(default_items(), default_magic()))
}

/// The name to show and press in the menu: Chinese first, then English, then Japanese.
pub fn display_name(names: &TrilingualNames) -> &str {
    names
        .zhc
        .as_deref()
        .or(names.en.as_deref())
        .or(names.ja.as_deref())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ffpr_data::{
        GameData, GameDataIndexes, GameDataSummary, GameItemDetails, ItemKind, MagicRow,
        TrilingualNames, empty_world_encounters,
    };
    use serde_json::json;

    use super::{BattleCatalog, ItemEffect, MagicEffect, catalog_from_data};
    use crate::battle::rules::expr::{Evaluation, evaluate};
    use crate::battle::rules::gambit::{default_table, is_revive_action};
    use crate::battle::rules::types::BattleSnapshot;

    fn game_data(items: Vec<GameItemDetails>, magic: Vec<MagicRow>) -> GameData {
        GameData {
            game: "ff5".to_owned(),
            summary: GameDataSummary::default(),
            maps: Vec::new(),
            static_maps: Vec::new(),
            events: Vec::new(),
            npcs: Vec::new(),
            chests: Vec::new(),
            hidden_items: Vec::new(),
            exits: Vec::new(),
            points: Vec::new(),
            save_points: Vec::new(),
            restore_points: Vec::new(),
            shops: Vec::new(),
            monsters: Vec::new(),
            encounters: Vec::new(),
            world_encounters: empty_world_encounters(),
            items,
            magic,
            treasures: Vec::new(),
            characters: Vec::new(),
            character_growth: Vec::new(),
            character_experience: Vec::new(),
            npc_door_openers: Vec::new(),
            indexes: GameDataIndexes::default(),
        }
    }

    fn content(
        id: i64,
        kind: ItemKind,
        type_value: i64,
        ja: &str,
        zhc: &str,
        cures: &[&str],
    ) -> GameItemDetails {
        GameItemDetails {
            id,
            kind,
            type_id: Some(if kind == ItemKind::Item { 1 } else { 4 }),
            type_value: Some(type_value),
            name_key: None,
            names: TrilingualNames {
                ja: Some(ja.to_owned()),
                en: None,
                zhc: Some(zhc.to_owned()),
            },
            restores: None,
            revive: None,
            cures: cures.iter().map(|s| (*s).to_owned()).collect(),
            price: None,
        }
    }

    fn magic(id: i64, name: &str, cures: &[&str]) -> MagicRow {
        MagicRow {
            id,
            name: Some(name.to_owned()),
            school: Some("White".to_owned()),
            mp: Some(4),
            cures: cures.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn fixture() -> BattleCatalog {
        let data = game_data(
            vec![
                content(4, ItemKind::Item, 3, "フェニックスの尾", "不死鸟之尾", &[]),
                content(2, ItemKind::Item, 1, "ポーション", "恢复药", &[]),
                content(108, ItemKind::Magic, 108, "ケアル", "治疗", &[]),
                content(115, ItemKind::Magic, 115, "レイズ", "复活", &[]),
            ],
            vec![magic(108, "治疗", &[]), magic(115, "复活", &[])],
        );
        catalog_from_data(&data)
    }

    #[test]
    fn the_same_item_is_found_by_its_japanese_and_chinese_data_names() {
        let catalog = fixture();
        assert_eq!(
            catalog.item_by_name("フェニックスの尾").map(|item| item.id),
            Some(4)
        );
        assert_eq!(
            catalog.item_by_name("不死鸟之尾").map(|item| item.id),
            Some(4)
        );
        assert!(
            catalog
                .item_by_name("フェニックスの尾")
                .is_some_and(|item| item.effects.contains(&ItemEffect::Revive))
        );
        assert!(
            catalog
                .item_by_name("ポーション")
                .is_some_and(|item| item.effects.contains(&ItemEffect::Heal))
        );
    }

    #[test]
    fn a_numeric_item_clause_counts_the_same_item_under_its_japanese_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let catalog = fixture();
        let snapshot = BattleSnapshot {
            allies: vec![],
            enemies: vec![],
            items: Some(BTreeMap::from([("フェニックスの尾".to_owned(), 2)])),
            catalog: Some(catalog),
            ..BattleSnapshot::default()
        };
        assert_eq!(evaluate("item(4)", &snapshot)?, Evaluation::Number(2.0));
        assert_eq!(
            evaluate("item(不死鸟之尾)", &snapshot)?,
            Evaluation::Number(2.0)
        );
        Ok(())
    }

    #[test]
    fn the_same_spell_is_found_by_its_japanese_and_chinese_data_names() {
        let catalog = fixture();
        assert_eq!(
            catalog.magic_by_name("レイズ").map(|spell| spell.id),
            Some(115)
        );
        assert_eq!(
            catalog.magic_by_name("复活").map(|spell| spell.id),
            Some(115)
        );
        assert!(
            catalog
                .magic_by_name("ケアル")
                .is_some_and(|spell| spell.effects.contains(&MagicEffect::Heal))
        );
    }

    #[test]
    fn revive_recognition_uses_the_catalog_id_not_the_localized_name() {
        let catalog = fixture();
        assert!(is_revive_action("道具:フェニックスの尾", None, &catalog));
        assert!(is_revive_action("道具:不死鸟之尾", None, &catalog));
        assert!(is_revive_action("白魔法:レイズ", None, &catalog));
        assert!(is_revive_action("白魔法:复活", None, &catalog));
        assert!(!is_revive_action("白魔法:ケアル", None, &catalog));
    }

    #[test]
    fn the_default_table_carries_item_and_spell_ids_next_to_the_display_names() {
        let catalog = fixture();
        let party = vec![json!({
            "name": "角色甲",
            "hp": 80,
            "maxHp": 100,
            "mp": 20,
            "jobName": "白魔法师",
            "abilities": [{ "name": "ケアル", "mp": 4 }],
        })];
        let table = default_table(&party, &catalog);
        let rules = table.get("角色甲").map(Vec::as_slice).unwrap_or(&[]);
        let revive = rules
            .iter()
            .find(|rule| rule.get("itemId").and_then(|v| v.as_i64()) == Some(4));
        assert!(revive.is_some());
        if let Some(revive) = revive {
            assert_eq!(
                revive.get("do").and_then(|v| v.as_str()),
                Some("道具:不死鸟之尾")
            );
            assert!(
                revive
                    .get("if")
                    .and_then(|v| v.as_str())
                    .is_some_and(|cond| cond.contains("item.4 > 0"))
            );
        }
        let spell = rules
            .iter()
            .find(|rule| rule.get("magicId").and_then(|v| v.as_i64()) == Some(115));
        assert!(spell.is_some());
        if let Some(spell) = spell {
            assert_eq!(
                spell.get("do").and_then(|v| v.as_str()),
                Some("白魔法:复活")
            );
        }
    }

    #[test]
    fn catalog_from_data_handles_static_only_magic_and_restore_effects() {
        use ffpr_data::export::ItemRestores;

        let elixir = GameItemDetails {
            id: 99,
            kind: ItemKind::Item,
            type_id: Some(1),
            type_value: Some(13),
            name_key: None,
            names: TrilingualNames {
                ja: None,
                en: Some("TestMix".to_owned()),
                zhc: Some("测试混合药".to_owned()),
            },
            restores: Some(ItemRestores {
                hp: Some(100),
                mp: Some(50),
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            }),
            revive: None,
            cures: vec!["毒".to_owned()],
            price: None,
        };
        let data = game_data(vec![elixir], vec![magic(110, "解毒", &["毒"])]);
        let catalog = catalog_from_data(&data);
        let item = catalog.item(99);
        assert!(item.is_some());
        if let Some(item) = item {
            assert_eq!(
                item.effects,
                vec![
                    ItemEffect::Elixir,
                    ItemEffect::Cure,
                    ItemEffect::Heal,
                    ItemEffect::Ether
                ]
            );
            assert_eq!(item.power, 150);
        }
        let spell = catalog.magic(110);
        assert!(spell.is_some());
        if let Some(spell) = spell {
            assert_eq!(spell.names.zhc.as_deref(), Some("解毒"));
            assert_eq!(spell.effects, vec![MagicEffect::Cure]);
            assert_eq!(spell.cures, vec!["毒"]);
        }
    }
}
