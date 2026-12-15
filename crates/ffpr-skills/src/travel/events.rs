//! Attribute an off-plan story stop or unexpected map change to the event(s) on the cell where
//! walking stopped. 11-24: map 191 (32,35) carries four events with different flag conditions;
//! the old code reported the first row (`sc_e_0008`) even though its `ScenarioFlag1[7]=0` no
//! longer held on the live game, sending the model to the wrong event.
//!
//! Availability comes from the live `scenarioflags`, never from the conditions alone. A
//! condition with an unreadable part ranks after a definitely-true one, and every remaining
//! candidate is listed. A condition that is definitely false is dropped.
//!
//! Dialogue/choice text is not used to narrow the candidates: `NavigateResult` carries choice
//! option labels only, while `data/script` summarizes `Msg` as a message key and `Select` as a
//! mode/default choice without the text, and `GameData` does not load the message tables. There
//! is no script text to compare against yet.
//!
//! Corresponds to TypeScript `src/skills/travel/events.ts`.

use ffpr_data::{
    FlagState, MapEvent, PathCondition, Truth, all_conditions, condition_of_entity, evaluate_path,
};
use serde::{Deserialize, Serialize};

/// Definite or partial match of one event condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventTruth {
    True,
    Unknown,
}

/// One event on a cell that may have fired.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellEventCandidate {
    pub event: MapEvent,
    /// `true` is a definite match; `unknown` means part of its condition could not be read.
    pub truth: EventTruth,
}

/// Attribution of the events on one cell.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellEventAttribution {
    pub candidates: Vec<CellEventCandidate>,
    /// How many events were dropped because their conditions definitely do not hold.
    pub excluded: i64,
    /// The sentence after the cell, e.g. `触发了事件 X（…）`; null when none can hold.
    pub text: Option<String>,
}

/// Pick the events on one cell that may have fired. `flags` is the live `ScenarioFlags.flags`
/// table, or null when `scenarioflags` could not be read; null keeps conditional events as
/// unknown instead of treating them as false.
pub fn attribute_cell_events(
    events: &[MapEvent],
    flags: Option<&FlagState>,
) -> CellEventAttribution {
    let empty = FlagState::new();
    let state = flags.unwrap_or(&empty);
    let mut candidates: Vec<CellEventCandidate> = Vec::new();
    let mut excluded: i64 = 0;
    for event in events {
        let truth = evaluate_path(&condition_of_event(event), state);
        match truth {
            Truth::False => {
                excluded += 1;
            }
            Truth::True => candidates.push(CellEventCandidate {
                event: event.clone(),
                truth: EventTruth::True,
            }),
            Truth::Unknown => candidates.push(CellEventCandidate {
                event: event.clone(),
                truth: EventTruth::Unknown,
            }),
        }
    }
    let mut ordered: Vec<CellEventCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.truth == EventTruth::True)
        .cloned()
        .collect();
    ordered.extend(
        candidates
            .into_iter()
            .filter(|candidate| candidate.truth == EventTruth::Unknown),
    );
    let text = text_of(&ordered);
    CellEventAttribution {
        candidates: ordered,
        excluded,
        text,
    }
}

fn condition_of_event(event: &MapEvent) -> PathCondition {
    let Some(condition) = &event.condition else {
        return PathCondition::unknown("事件条件读不出");
    };
    all_conditions(condition.iter().map(condition_of_entity))
}

fn text_of(candidates: &[CellEventCandidate]) -> Option<String> {
    let first = candidates.first()?;
    if candidates.len() == 1 {
        return Some(match first.truth {
            EventTruth::True => format!("触发了事件 {}", label_of(first)),
            EventTruth::Unknown => format!("可能是事件 {}", label_of(first)),
        });
    }
    let all_true = candidates
        .iter()
        .all(|candidate| candidate.truth == EventTruth::True);
    let head = if all_true {
        format!("有 {} 个事件条件都成立", candidates.len())
    } else {
        format!("有 {} 个候选事件", candidates.len())
    };
    let labels = candidates
        .iter()
        .map(label_of)
        .collect::<Vec<_>>()
        .join("；");
    Some(format!("{head}：{labels}"))
}

fn label_of(candidate: &CellEventCandidate) -> String {
    let unknown = if candidate.truth == EventTruth::Unknown {
        "，条件读不到"
    } else {
        ""
    };
    let entity_id = candidate
        .event
        .entity_id
        .map_or_else(|| "null".to_owned(), |id| id.to_string());
    format!(
        "{}（{}#{}{unknown}）",
        candidate.event.name, candidate.event.file, entity_id
    )
}

#[cfg(test)]
mod tests {
    use ffpr_data::{CellRect, EntityCondition, EventTrigger, FlagState, MapEvent};

    use super::{EventTruth, attribute_cell_events};

    const CELL: [i64; 2] = [0, 0];

    fn cell_event(
        name: &str,
        file: &str,
        entity_id: i64,
        condition: Vec<EntityCondition>,
    ) -> MapEvent {
        MapEvent {
            map_id: 30,
            event: EventTrigger {
                file: file.to_owned(),
                name: name.to_owned(),
                cell: Some(CELL),
                rect: Some(CellRect {
                    x1: CELL[0],
                    y1: CELL[1],
                    x2: CELL[0],
                    y2: CELL[1],
                }),
                script_id: Some(1),
                object_type: Some(2),
                entity_id: Some(entity_id),
                solid: None,
                encounter_group_id: None,
                monster_ids: None,
                layer: Some(file.to_owned()),
                condition: Some(condition),
                inline: false,
                allowed_transport: None,
                requires_vehicle: None,
                accept_action_direction: None,
            },
        }
    }

    fn condition(flag: &str, index: i64, value: i64) -> Vec<EntityCondition> {
        vec![EntityCondition {
            flag: flag.to_owned(),
            index,
            value,
        }]
    }

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), *value))
            .collect()
    }

    fn event_off() -> MapEvent {
        cell_event(
            "sc_e_a:甲",
            "ev_a.json",
            8,
            condition("ScenarioFlag1", 7, 0),
        )
    }

    fn event_on() -> MapEvent {
        cell_event(
            "sc_e_b:乙",
            "ev_b.json",
            7,
            condition("ScenarioFlag1", 7, 1),
        )
    }

    fn event_other() -> MapEvent {
        cell_event(
            "sc_e_c:丙",
            "ev_c.json",
            14,
            condition("ScenarioFlag1", 8, 1),
        )
    }

    fn event_unreadable() -> MapEvent {
        cell_event(
            "sc_e_d:丁",
            "ev_d.json",
            17,
            condition("ScenarioFlag1", 99, 1),
        )
    }

    #[test]
    fn event_attribution_keeps_only_the_event_whose_live_condition_holds() {
        let attribution = attribute_cell_events(
            &[event_off(), event_on(), event_other()],
            Some(&flags(&[("ScenarioFlag1[7]", 1), ("ScenarioFlag1[8]", 0)])),
        );
        assert_eq!(attribution.candidates.len(), 1);
        assert_eq!(attribution.candidates[0].event.name, "sc_e_b:乙");
        assert_eq!(attribution.excluded, 2);
        let text = attribution.text.unwrap_or_default();
        assert!(text.contains("触发了事件 sc_e_b:乙"));
        assert!(!text.contains("sc_e_a") && !text.contains("sc_e_c"));
    }

    #[test]
    fn event_attribution_lists_a_definitely_true_event_before_an_unreadable_one() {
        let attribution = attribute_cell_events(
            &[event_unreadable(), event_off(), event_on()],
            Some(&flags(&[("ScenarioFlag1[7]", 1)])),
        );
        assert_eq!(
            attribution
                .candidates
                .iter()
                .map(|candidate| (candidate.event.name.as_str(), candidate.truth))
                .collect::<Vec<_>>(),
            vec![
                ("sc_e_b:乙", EventTruth::True),
                ("sc_e_d:丁", EventTruth::Unknown)
            ]
        );
        let text = attribution.text.unwrap_or_default();
        assert!(text.contains("2 个候选事件"));
        let true_pos = text.find("sc_e_b:乙").unwrap_or(usize::MAX);
        let unknown_pos = text.find("sc_e_d:丁").unwrap_or(usize::MAX);
        assert!(true_pos < unknown_pos);
    }

    #[test]
    fn event_attribution_lists_every_event_whose_live_condition_holds() {
        let attribution = attribute_cell_events(
            &[event_on(), event_other()],
            Some(&flags(&[("ScenarioFlag1[7]", 1), ("ScenarioFlag1[8]", 1)])),
        );
        assert_eq!(attribution.candidates.len(), 2);
        let text = attribution.text.unwrap_or_default();
        assert!(text.contains("有 2 个事件条件都成立"));
        assert!(text.contains("sc_e_b:乙"));
        assert!(text.contains("sc_e_c:丙"));
    }

    #[test]
    fn event_attribution_calls_a_single_unreadable_candidate_possible_not_fired() {
        let attribution = attribute_cell_events(&[event_unreadable()], Some(&flags(&[])));
        assert_eq!(attribution.candidates.len(), 1);
        let text = attribution.text.unwrap_or_default();
        assert!(text.contains("可能是事件 sc_e_d:丁"));
        assert!(text.contains("条件读不到"));
    }

    #[test]
    fn event_attribution_reports_no_candidate_when_every_live_condition_is_false() {
        let attribution = attribute_cell_events(
            &[event_off(), event_other()],
            Some(&flags(&[("ScenarioFlag1[7]", 1), ("ScenarioFlag1[8]", 0)])),
        );
        assert!(attribution.candidates.is_empty());
        assert_eq!(attribution.text, None);
        assert_eq!(attribution.excluded, 2);
    }
}
