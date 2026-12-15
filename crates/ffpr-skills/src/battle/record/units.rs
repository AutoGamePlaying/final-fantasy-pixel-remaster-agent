//! Turning typed battle-menu rows into record units and diffing two readings of one side
//! (task 36). The io layer has already stripped icon markers and narrowed fields, so this file
//! only translates status names via `battle::rules::statuses`, narrows nulls, and compares rows;
//! it never rewrites a display name.
//!
//! Corresponds to `src/skills/battle/record/units.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::BattleUnit as BattleMenuUnit;
use serde_json::{Map, Value};

use crate::battle::rules::statuses;

use super::types::{BattleUnit, NumberChange, StatusChange, UnitChange, UnitSide};

/// Battle-menu rows as record units; a row the bridge could not name is left out. `battle_units`
/// takes io's typed rows, so callers never hand raw bridge JSON to the record.
pub fn battle_units(rows: &[BattleMenuUnit]) -> Vec<BattleUnit> {
    let mut out = Vec::new();
    for row in rows {
        if let Some(unit) = battle_unit(row) {
            out.push(unit);
        }
    }
    out
}

fn battle_unit(row: &BattleMenuUnit) -> Option<BattleUnit> {
    let name = row.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() {
        return None;
    }
    let max_hp = row.max_hp.or(row.hp).unwrap_or(0);
    let status_row = Value::Object(Map::from_iter([(
        "status".to_owned(),
        Value::Array(row.status.iter().cloned().map(Value::String).collect()),
    )]));
    Some(BattleUnit {
        name: name.to_owned(),
        id: row.id,
        book: Some(row.book),
        max_hp,
        hp: row.hp.unwrap_or(0),
        mp: row.mp,
        status: statuses(&status_row),
        boss: row.boss,
    })
}

/// Field changes of one unit in one turn; a field is `None` when it did not change.
pub fn changes_for(
    side: UnitSide,
    before_rows: &[BattleUnit],
    after_rows: &[BattleUnit],
) -> Vec<UnitChange> {
    let mut out = Vec::new();
    for (index, after_unit) in after_rows.iter().enumerate() {
        let mut before_unit = before_rows.get(index);
        if before_unit.is_none_or(|unit| !same_unit(unit, after_unit)) {
            before_unit = before_rows.iter().find(|unit| same_unit(unit, after_unit));
        }
        let Some(before_unit) = before_unit else {
            continue;
        };
        let hp = (before_unit.hp != after_unit.hp).then_some(NumberChange {
            from: before_unit.hp,
            to: after_unit.hp,
        });
        let mp = match (before_unit.mp, after_unit.mp) {
            (Some(from), Some(to)) if from != to => Some(NumberChange { from, to }),
            _ => None,
        };
        let status = (before_unit.status != after_unit.status).then(|| StatusChange {
            from: before_unit.status.clone(),
            to: after_unit.status.clone(),
        });
        if hp.is_some() || mp.is_some() || status.is_some() {
            out.push(UnitChange {
                side,
                name: after_unit.name.clone(),
                id: after_unit.id,
                hp,
                mp,
                status,
            });
        }
    }
    out
}

fn same_unit(a: &BattleUnit, b: &BattleUnit) -> bool {
    if let (Some(a_id), Some(b_id)) = (a.id, b.id) {
        return a_id == b_id;
    }
    a.name == b.name
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use ffpr_io::parse_battle_menu;
    use serde_json::{Value, json};

    use super::{battle_units, changes_for};
    use crate::battle::record::types::{NumberChange, StatusChange, UnitChange, UnitSide};

    fn fixture_menu() -> Result<ffpr_io::BattleMenu, Box<dyn std::error::Error>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/fixtures/skills/battle/record/battle-menu.json");
        let raw: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        let menu = parse_battle_menu(&json!({ "battlemenu": raw["battlemenu"] }))?;
        Ok(menu)
    }

    #[test]
    fn battle_units_uses_io_typed_rows_and_drops_an_unnamed_enemy()
    -> Result<(), Box<dyn std::error::Error>> {
        let menu = fixture_menu()?;
        let party = battle_units(menu.players.as_deref().unwrap_or(&[]));
        let enemies = battle_units(menu.enemies.as_deref().unwrap_or(&[]));

        let party_names: Vec<&str> = party.iter().map(|unit| unit.name.as_str()).collect();
        assert_eq!(party_names, ["角色甲", "角色乙"]);
        assert_eq!(party[0].status, ["毒"]);
        assert_eq!(party[1].status, ["战斗不能"]);
        assert_eq!(party[0].book, Some(None));
        assert_eq!(enemies.len(), 1);
        assert_eq!(enemies[0].name, "测试小怪");
        assert_eq!(enemies[0].book, Some(Some(9101)));
        Ok(())
    }

    #[test]
    fn changes_for_tracks_hp_mp_and_status_diffs_matching_by_id_or_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let menu = fixture_menu()?;
        let before = battle_units(menu.players.as_deref().unwrap_or(&[]));
        let mut after = before.clone();
        after[0].hp = 30;
        after[0].mp = Some(6);
        after[0].status = Vec::new();

        let changes = changes_for(UnitSide::Party, &before, &after);
        assert_eq!(
            changes,
            vec![UnitChange {
                side: UnitSide::Party,
                name: "角色甲".to_owned(),
                id: Some(9001),
                hp: Some(NumberChange { from: 40, to: 30 }),
                mp: Some(NumberChange { from: 10, to: 6 }),
                status: Some(StatusChange {
                    from: vec!["毒".to_owned()],
                    to: Vec::new(),
                }),
            }]
        );
        Ok(())
    }
}
