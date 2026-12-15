//! Folding the io layer's typed `battle.act` / `battle.hit` pushes (task 40, bridge 0.13) into
//! the record's event shape. Names already arrive cleaned of icon markers, and a missing field is
//! `None`; this module only maps them, never re-reads the raw JSON.
//!
//! Corresponds to `src/skills/battle/record/events.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::{BattleActEvent, BattleHitEvent};

use super::types::{BattleRecordEvent, BattleRecordEventKind};

const MAGIC_COMMANDS: [&str; 6] = ["魔法", "召唤", "青魔法", "时魔法", "白魔法", "黑魔法"];

const MAGIC_ACTIONS: [&str; 20] = [
    "炎", "冰", "雷", "风", "水", "土", "毒", "神圣", "核融", "陨石", "究极", "治疗", "复活",
    "护盾", "加速", "减速", "沉默", "睡眠", "麻痹", "混乱",
];

/// Either a typed `battle.act` or `battle.hit` push from the io stream layer.
#[derive(Debug, Clone, Copy)]
pub enum BattleStreamEvent<'a> {
    Act(&'a BattleActEvent),
    Hit(&'a BattleHitEvent),
}

impl<'a> From<&'a BattleActEvent> for BattleStreamEvent<'a> {
    fn from(event: &'a BattleActEvent) -> Self {
        Self::Act(event)
    }
}

impl<'a> From<&'a BattleHitEvent> for BattleStreamEvent<'a> {
    fn from(event: &'a BattleHitEvent) -> Self {
        Self::Hit(event)
    }
}

/// One typed push; `None` when the action has no actor to name.
pub fn parse_battle_event<'a>(
    event: impl Into<BattleStreamEvent<'a>>,
    fallback_at: f64,
) -> Option<BattleRecordEvent> {
    match event.into() {
        BattleStreamEvent::Act(act) => parse_act(act, fallback_at),
        BattleStreamEvent::Hit(hit) => parse_hit(hit, fallback_at),
    }
}

fn parse_act(event: &BattleActEvent, fallback_at: f64) -> Option<BattleRecordEvent> {
    let actor = event
        .actor
        .as_ref()
        .and_then(|unit| unit.name.as_deref())
        .unwrap_or("");
    if actor.is_empty() {
        return None;
    }
    let command = event
        .command
        .as_ref()
        .and_then(|cmd| cmd.name.as_deref())
        .unwrap_or("");
    let action = event
        .abilities
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|ability| ability.name.as_deref())
        .find(|name| !name.is_empty())
        .unwrap_or(command)
        .to_owned();
    let target = event
        .targets
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|unit| unit.name.as_deref())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join("、");
    let counter = event.counter.unwrap_or(false);
    let magic = is_magic(command, &action);
    Some(BattleRecordEvent {
        at: fallback_at,
        kind: BattleRecordEventKind::Act,
        actor: actor.to_owned(),
        action,
        target,
        counter,
        value: None,
        heal: false,
        magic: Some(magic),
        detail: None,
    })
}

fn parse_hit(event: &BattleHitEvent, fallback_at: f64) -> Option<BattleRecordEvent> {
    let brief = event.act.as_ref()?;
    let actor = brief
        .actor
        .as_ref()
        .and_then(|unit| unit.name.as_deref())
        .unwrap_or("");
    if actor.is_empty() {
        return None;
    }
    let command = brief
        .command
        .as_ref()
        .and_then(|cmd| cmd.name.as_deref())
        .unwrap_or("");
    let action = brief
        .abilities
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|ability| ability.name.as_deref())
        .find(|name| !name.is_empty())
        .unwrap_or(command)
        .to_owned();
    let target = event
        .target
        .as_ref()
        .and_then(|unit| unit.name.as_deref())
        .filter(|name| !name.is_empty())
        .unwrap_or("")
        .to_owned();
    let counter = brief.counter.unwrap_or(false);
    let magic = is_magic(command, &action);
    let value = event
        .value
        .filter(|number| {
            number.is_finite()
                && *number >= i64::MIN as f64
                && *number < 9_223_372_036_854_775_808.0
        })
        .map(|number| number.trunc() as i64);
    let hit = event.hit.as_deref().unwrap_or("");
    let heal = event.heal || hit == "Recovery";
    let miss = event.miss || hit == "Miss";
    let mut parts: Vec<&str> = Vec::new();
    if miss {
        parts.push("落空");
    }
    if !hit.is_empty() {
        parts.push(hit);
    }
    for condition in &event.conditions {
        if let Some(name) = condition.name.as_deref()
            && !name.is_empty()
        {
            parts.push(name);
        }
    }
    let detail = if parts.is_empty() {
        None
    } else {
        Some(parts.join("·"))
    };
    Some(BattleRecordEvent {
        at: fallback_at,
        kind: BattleRecordEventKind::Hit,
        actor: actor.to_owned(),
        action,
        target,
        counter,
        value,
        heal,
        magic: Some(magic),
        detail,
    })
}

fn is_magic(command: &str, action: &str) -> bool {
    MAGIC_COMMANDS.iter().any(|word| command.contains(word))
        || MAGIC_ACTIONS.iter().any(|word| action.contains(word))
}

#[cfg(test)]
mod tests {
    use ffpr_io::{
        BattleAbilityRef, BattleActBrief, BattleActEvent, BattleCommandRef, BattleConditionRef,
        BattleHitEvent, BattleUnitRef, StreamHeader,
    };

    use super::parse_battle_event;
    use crate::battle::record::types::BattleRecordEventKind;

    fn header() -> StreamHeader {
        StreamHeader {
            seq: None,
            t: None,
            frame: None,
            error: None,
        }
    }

    fn unit(name: Option<&str>) -> BattleUnitRef {
        BattleUnitRef {
            side: None,
            name: name.map(str::to_owned),
            id: None,
            book: None,
            hp: None,
            max_hp: None,
        }
    }

    #[test]
    fn parse_battle_event_formats_hit_detail_after_magic_in_json()
    -> Result<(), Box<dyn std::error::Error>> {
        let hit = BattleHitEvent {
            header: header(),
            act: Some(BattleActBrief {
                actor: Some(unit(Some("测试首领"))),
                command: Some(BattleCommandRef {
                    id: Some(1.0),
                    name: Some("攻击".to_owned()),
                }),
                abilities: None,
                counter: Some(true),
            }),
            target: Some(unit(Some("角色甲"))),
            value: Some(3.0),
            hit: Some("Hit".to_owned()),
            hit_count: Some(1.0),
            miss: false,
            heal: false,
            conditions: vec![BattleConditionRef {
                name: Some("毒".to_owned()),
                change: Some("add".to_owned()),
            }],
        };
        let parsed = parse_battle_event(&hit, 12.5).expect("hit with actor parses");
        assert_eq!(parsed.kind, BattleRecordEventKind::Hit);
        assert_eq!(parsed.detail.as_deref(), Some("Hit·毒"));
        assert_eq!(parsed.magic, Some(false));
        assert_eq!(
            serde_json::to_string(&parsed)?,
            r#"{"at":12.5,"kind":"battle.hit","actor":"测试首领","action":"攻击","target":"角色甲","counter":true,"value":3,"heal":false,"magic":false,"detail":"Hit·毒"}"#
        );
        Ok(())
    }

    #[test]
    fn parse_battle_event_recognises_recovery_miss_and_multiple_targets() {
        let act = BattleActEvent {
            header: header(),
            actor: Some(unit(Some("角色甲"))),
            command: Some(BattleCommandRef {
                id: Some(9.0),
                name: Some("白魔法".to_owned()),
            }),
            abilities: Some(vec![BattleAbilityRef {
                id: Some(1.0),
                name: Some("测试治疗术".to_owned()),
                name_key: None,
            }]),
            items: None,
            targets: Some(vec![unit(Some("角色甲")), unit(Some("角色乙"))]),
            act: None,
            r#use: None,
            target_type: None,
            auto: None,
            counter: Some(false),
            counter_count: None,
        };
        let parsed_act = parse_battle_event(&act, 65.0).expect("act parses");
        assert_eq!(parsed_act.target, "角色甲、角色乙");
        assert_eq!(parsed_act.action, "测试治疗术");
        assert_eq!(parsed_act.magic, Some(true));
        assert_eq!(parsed_act.detail, None);

        let miss_hit = BattleHitEvent {
            header: header(),
            act: Some(BattleActBrief {
                actor: Some(unit(Some("测试首领"))),
                command: Some(BattleCommandRef {
                    id: Some(1.0),
                    name: Some("攻击".to_owned()),
                }),
                abilities: None,
                counter: None,
            }),
            target: Some(unit(Some("角色甲"))),
            value: Some(0.0),
            hit: Some("Miss".to_owned()),
            hit_count: None,
            miss: false,
            heal: false,
            conditions: Vec::new(),
        };
        let parsed_miss = parse_battle_event(&miss_hit, 10.0).expect("miss hit parses");
        assert_eq!(parsed_miss.detail.as_deref(), Some("落空·Miss"));
        assert!(!parsed_miss.heal);

        let heal_hit = BattleHitEvent {
            hit: Some("Recovery".to_owned()),
            value: Some(42.0),
            ..miss_hit
        };
        let parsed_heal = parse_battle_event(&heal_hit, 11.0).expect("heal hit parses");
        assert!(parsed_heal.heal);
        assert_eq!(parsed_heal.detail.as_deref(), Some("Recovery"));
    }
}
