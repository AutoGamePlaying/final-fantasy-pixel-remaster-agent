//! Building the strategy snapshot from io's typed replies (task 07): `battlemenu` supplies both
//! unit rows, `sample.battle` is the older-bridge fallback, and `sample.party` adds the current
//! job and learned spells. This is the only place that reads battle reply fields; expressions
//! and the executor see the pure snapshot. Also maps recorded battle events into the strategy
//! snapshot's event shape.
//!
//! Corresponds to `src/skills/battle/rules/snapshot.ts` and `snapshotEvents` in
//! `src/skills/battle/rules/execute.ts` (`docs/migration-plan.md` §3 and §6 M5).

use std::collections::BTreeMap;

use ffpr_io::{BattleMenu, BattleUnit, PartyMember, Sample};
use serde::{Deserialize, Serialize};

use crate::battle::record::BattleRecordEvent;

use super::catalog::BattleCatalog;
use super::types::{BattleEvent, BattleSnapshot, SnapshotAbility, SnapshotUnit};

/// What one turn adds to the reply data: the actor, counters, held items, and events.
#[derive(Debug, Clone)]
pub struct BattleSnapshotInput<'a> {
    pub menu: &'a BattleMenu,
    pub sample: Option<&'a Sample>,
    /// The ally whose command is being chosen; defaults to the menu's actor.
    pub actor: Option<&'a str>,
    /// How many times the actor has acted, from 1.
    pub turn: Option<i64>,
    /// Seconds since the battle started.
    pub seconds: Option<f64>,
    pub items: Option<BTreeMap<String, i64>>,
    pub events: Option<Vec<BattleEvent>>,
    /// Item and spell ids for rules that carry ids instead of localized names (task 66).
    pub catalog: Option<BattleCatalog>,
}

impl<'a> BattleSnapshotInput<'a> {
    pub fn new(menu: &'a BattleMenu) -> Self {
        Self {
            menu,
            sample: None,
            actor: None,
            turn: None,
            seconds: None,
            items: None,
            events: None,
            catalog: None,
        }
    }
}

/// One battle reading. Each side falls back to `sample.battle` only when the menu could not read
/// that side (`None`); an empty slice is a real "no rows". The `boss` and `not_escape` flags are
/// the union of both replies and unknown counts as "cannot leave" (task 38), so a rule never
/// flees a fight the game cannot confirm is fleeable.
pub fn battle_snapshot(input: BattleSnapshotInput<'_>) -> BattleSnapshot {
    let menu = input.menu;
    let sample = input.sample;
    let fallback = sample.and_then(|s| s.battle.as_ref());
    let players = menu
        .players
        .as_deref()
        .or_else(|| fallback.and_then(|battle| battle.players.as_deref()))
        .unwrap_or(&[]);
    let enemies = menu
        .enemies
        .as_deref()
        .or_else(|| fallback.and_then(|battle| battle.enemies.as_deref()))
        .unwrap_or(&[]);
    let party = sample.map_or(&[][..], |s| s.party.as_slice());
    let allies = units_of(players)
        .into_iter()
        .map(|unit| with_party(unit, party))
        .collect();
    let foes = units_of(enemies);
    let actor = input
        .actor
        .or(menu.actor.as_deref())
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let boss = menu.boss == Some(true)
        || fallback.is_some_and(|battle| battle.boss == Some(true))
        || foes.iter().any(|unit| unit.boss == Some(true));
    // Unknown notEscape/boss must not read as "can flee": only an explicit false from the
    // current menu (and no true from either reply) allows it.
    let not_escape = menu.not_escape != Some(false)
        || fallback.is_some_and(|battle| battle.not_escape == Some(true))
        || menu.boss.is_none();
    let timer_active = sample
        .and_then(|s| s.timer.as_ref())
        .is_some_and(|timer| timer.active);
    BattleSnapshot {
        allies,
        enemies: foes,
        items: input.items,
        actor,
        turn: input.turn,
        seconds: input.seconds,
        boss: Some(boss),
        not_escape: Some(not_escape),
        timer_active: Some(timer_active),
        events: input.events,
        catalog: input.catalog,
    }
}

/// Battle-menu rows as snapshot units; a row the bridge could not name is left out.
fn units_of(rows: &[BattleUnit]) -> Vec<SnapshotUnit> {
    let mut out = Vec::new();
    for row in rows {
        let name = row.name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        out.push(SnapshotUnit {
            name: name.to_owned(),
            id: row.id,
            hp: row.hp.unwrap_or(0),
            max_hp: row.max_hp,
            mp: row.mp,
            max_mp: None,
            status: Some(row.status.clone()),
            buffs: None,
            weak: None,
            absorbs: None,
            immune: None,
            boss: Some(row.boss),
            job_name: None,
            abilities: None,
        });
    }
    out
}

/// Add the sample party's current job and learned spells to an ally, matched by name. Abilities
/// are set only when the bridge read the list: `None` means it cannot say, and
/// `gambit::can_heal_member` then refuses to guess a healing spell (task 38).
fn with_party(mut unit: SnapshotUnit, party: &[PartyMember]) -> SnapshotUnit {
    let Some(row) = party
        .iter()
        .find(|member| member.name.as_deref().unwrap_or("").trim() == unit.name)
    else {
        return unit;
    };
    let job_name = row.job_name.as_deref().map(str::trim).unwrap_or("");
    if !job_name.is_empty() {
        unit.job_name = Some(job_name.to_owned());
    }
    if let Some(raw_abilities) = &row.abilities {
        let mut abilities = Vec::new();
        for ability in raw_abilities {
            let name = ability.name.as_deref().map(str::trim).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            abilities.push(SnapshotAbility {
                name: name.to_owned(),
                id: None,
                mp: ability.mp,
                r#type: ability.r#type,
            });
        }
        unit.abilities = Some(abilities);
    }
    unit
}

/// The battle-record event fields the rules need (`src/skills/battle/rules/execute.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedBattleEvent {
    /// Seconds since the battle started.
    pub at: f64,
    pub actor: String,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic: Option<bool>,
    pub counter: bool,
}

/// Provides the recorded-event fields needed by [`snapshot_events`].
pub trait AsRecordedBattleEvent {
    fn to_battle_event(&self) -> BattleEvent;
}

impl AsRecordedBattleEvent for RecordedBattleEvent {
    fn to_battle_event(&self) -> BattleEvent {
        BattleEvent {
            at: Some(self.at),
            actor: self.actor.clone(),
            target: Some(self.target.clone()),
            ability: self.action.clone(),
            magic: Some(self.magic == Some(true)),
            countered: Some(self.counter),
        }
    }
}

impl AsRecordedBattleEvent for BattleRecordEvent {
    fn to_battle_event(&self) -> BattleEvent {
        BattleEvent {
            at: Some(self.at),
            actor: self.actor.clone(),
            target: Some(self.target.clone()),
            ability: self.action.clone(),
            magic: Some(self.magic == Some(true)),
            countered: Some(self.counter),
        }
    }
}

/// Map the battle record's bridge pushes to the strategy snapshot's events.
pub fn snapshot_events<E: AsRecordedBattleEvent>(events: &[E]) -> Vec<BattleEvent> {
    events
        .iter()
        .map(AsRecordedBattleEvent::to_battle_event)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;

    use ffpr_io::{parse_battle_menu, parse_sample};
    use serde_json::{Value, json};

    use super::{BattleSnapshotInput, RecordedBattleEvent, battle_snapshot, snapshot_events};
    use crate::battle::record::{BattleRecordEvent, BattleRecordEventKind};
    use crate::battle::rules::types::{BattleEvent, SnapshotAbility};

    fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/fixtures/skills/battle/rules/battle-replies.json");
        let parsed: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        Ok(parsed)
    }

    #[test]
    fn battle_menu_and_sample_build_one_snapshot_with_party_job_and_spells()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture()?;
        let menu = parse_battle_menu(&json!({ "battlemenu": raw["menu"] }))?;
        let sample = parse_sample(&json!({ "sample": raw["sample"] }))?;
        let snapshot = battle_snapshot(BattleSnapshotInput {
            sample: Some(&sample),
            turn: Some(2),
            seconds: Some(5.0),
            items: Some(BTreeMap::from([("测试药".to_owned(), 1)])),
            events: Some(vec![BattleEvent {
                at: Some(3.0),
                actor: "角色甲".to_owned(),
                target: None,
                ability: "防御".to_owned(),
                magic: None,
                countered: None,
            }]),
            ..BattleSnapshotInput::new(&menu)
        });

        assert_eq!(snapshot.actor.as_deref(), Some("角色甲"));
        assert_eq!(snapshot.turn, Some(2));
        assert_eq!(snapshot.seconds, Some(5.0));
        assert_eq!(
            snapshot.items,
            Some(BTreeMap::from([("测试药".to_owned(), 1)]))
        );
        assert_eq!(snapshot.boss, Some(true));
        assert_eq!(snapshot.not_escape, Some(false));
        assert_eq!(snapshot.timer_active, Some(true));
        assert_eq!(
            snapshot
                .events
                .as_deref()
                .and_then(|events| events.first())
                .map(|event| event.ability.as_str()),
            Some("防御")
        );

        assert_eq!(snapshot.allies.len(), 2);
        let ally = &snapshot.allies[0];
        assert_eq!(ally.name, "角色甲");
        assert_eq!(ally.hp, 40);
        assert_eq!(ally.max_hp, Some(100));
        assert_eq!(ally.mp, Some(10));
        assert_eq!(ally.status.as_deref(), Some(&["毒".to_owned()][..]));
        assert_eq!(ally.job_name.as_deref(), Some("白魔法师"));
        assert_eq!(
            ally.abilities.as_deref(),
            Some(
                &[SnapshotAbility {
                    name: "测试治疗术".to_owned(),
                    id: None,
                    mp: Some(4),
                    r#type: Some(1),
                }][..]
            )
        );
        let fallen = &snapshot.allies[1];
        assert_eq!(fallen.name, "角色乙");
        assert_eq!(fallen.hp, 0);

        assert_eq!(snapshot.enemies.len(), 1);
        let boss = &snapshot.enemies[0];
        assert_eq!(boss.name, "测试首领");
        assert_eq!(boss.id, Some(9001));
        assert_eq!(boss.boss, Some(true));
        Ok(())
    }

    #[test]
    fn older_sample_without_abilities_leaves_snapshot_list_unset()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture()?;
        let menu = parse_battle_menu(&json!({ "battlemenu": raw["menu"] }))?;
        let older = parse_sample(&json!({
            "ok": true,
            "sample": { "party": [{ "name": "角色甲", "jobName": "测试职业" }] }
        }))?;
        let snapshot = battle_snapshot(BattleSnapshotInput {
            sample: Some(&older),
            ..BattleSnapshotInput::new(&menu)
        });
        let ally = &snapshot.allies[0];
        assert_eq!(ally.job_name.as_deref(), Some("测试职业"));
        assert_eq!(ally.abilities, None);

        let empty = parse_sample(&json!({
            "ok": true,
            "sample": { "party": [{ "name": "角色甲", "abilities": [] }] }
        }))?;
        let empty_snapshot = battle_snapshot(BattleSnapshotInput {
            sample: Some(&empty),
            ..BattleSnapshotInput::new(&menu)
        });
        let empty_ally = &empty_snapshot.allies[0];
        assert_eq!(empty_ally.abilities.as_deref(), Some(&[][..]));
        Ok(())
    }

    #[test]
    fn empty_menu_falls_back_to_sample_battle_and_unions_the_flags()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture()?;
        let menu = parse_battle_menu(&json!({ "battlemenu": raw["fallbackMenu"] }))?;
        let sample = parse_sample(&json!({ "sample": raw["fallbackSample"] }))?;
        let snapshot = battle_snapshot(BattleSnapshotInput {
            sample: Some(&sample),
            ..BattleSnapshotInput::new(&menu)
        });
        let ally_names: Vec<&str> = snapshot.allies.iter().map(|u| u.name.as_str()).collect();
        let enemy_names: Vec<&str> = snapshot.enemies.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(ally_names, ["角色丙"]);
        assert_eq!(enemy_names, ["测试小怪"]);
        assert_eq!(snapshot.not_escape, Some(true));
        assert_eq!(snapshot.boss, Some(true));
        assert_eq!(snapshot.timer_active, Some(false));
        assert_eq!(snapshot.actor, None);
        Ok(())
    }

    #[test]
    fn empty_menu_side_is_real_null_side_falls_back_and_unknown_flags_cannot_flee()
    -> Result<(), Box<dyn std::error::Error>> {
        let sample = parse_sample(&json!({
            "ok": true,
            "sample": {
                "battle": {
                    "active": true,
                    "players": [{ "name": "角色丙", "hp": 80, "maxHp": 80 }],
                    "enemies": [{ "name": "测试小怪", "hp": 20, "maxHp": 20 }],
                    "boss": false,
                    "notEscape": false
                }
            }
        }))?;

        let empty = parse_battle_menu(&json!({
            "battlemenu": { "battle": true, "players": [], "enemies": [] }
        }))?;
        let no_fallback = battle_snapshot(BattleSnapshotInput {
            sample: Some(&sample),
            ..BattleSnapshotInput::new(&empty)
        });
        assert!(no_fallback.allies.is_empty());
        assert!(no_fallback.enemies.is_empty());

        let unreadable = parse_battle_menu(&json!({
            "battlemenu": { "battle": true, "players": null, "enemies": null }
        }))?;
        let fallback = battle_snapshot(BattleSnapshotInput {
            sample: Some(&sample),
            ..BattleSnapshotInput::new(&unreadable)
        });
        let ally_names: Vec<&str> = fallback.allies.iter().map(|u| u.name.as_str()).collect();
        let enemy_names: Vec<&str> = fallback.enemies.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(ally_names, ["角色丙"]);
        assert_eq!(enemy_names, ["测试小怪"]);

        let unknown = parse_battle_menu(&json!({
            "battlemenu": {
                "battle": true,
                "players": [{ "name": "角色甲", "hp": 40 }],
                "enemies": [{ "name": "测试小怪", "hp": 20 }]
            }
        }))?;
        let flags = battle_snapshot(BattleSnapshotInput::new(&unknown));
        assert_eq!(flags.boss, Some(false));
        assert_eq!(flags.not_escape, Some(true));
        Ok(())
    }

    #[test]
    fn snapshot_events_maps_recorded_events_to_the_expression_shape() {
        let from_recorded = snapshot_events(&[RecordedBattleEvent {
            at: 1.0,
            actor: "测试首领".to_owned(),
            target: "角色甲".to_owned(),
            action: "测试火球".to_owned(),
            magic: Some(true),
            counter: false,
        }]);
        let expected = vec![BattleEvent {
            at: Some(1.0),
            actor: "测试首领".to_owned(),
            target: Some("角色甲".to_owned()),
            ability: "测试火球".to_owned(),
            magic: Some(true),
            countered: Some(false),
        }];
        assert_eq!(from_recorded, expected);

        let from_record = snapshot_events(&[BattleRecordEvent {
            at: 1.0,
            kind: BattleRecordEventKind::Act,
            actor: "测试首领".to_owned(),
            action: "测试火球".to_owned(),
            target: "角色甲".to_owned(),
            counter: false,
            value: None,
            heal: false,
            magic: None,
            detail: None,
        }]);
        assert_eq!(
            from_record,
            vec![BattleEvent {
                at: Some(1.0),
                actor: "测试首领".to_owned(),
                target: Some("角色甲".to_owned()),
                ability: "测试火球".to_owned(),
                magic: Some(false),
                countered: Some(false),
            }]
        );
    }
}
