//! Parity dump for the `skill-run` layer (`docs/rust-plan.md` §3, R3).
//!
//! Opens one fake game from a scenario file, invokes a fixed list of skills in order on the same
//! game state, and outputs every skill result (or its Chinese error message), every `GameIO` call
//! each step made, and the final fake-game state snapshot in canonical parity JSON.
//!
//! Corresponds to `src/host/cli/parity/skill-run.ts`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::anyhow;
use async_trait::async_trait;
use ffpr_data::shared::{Env, deps_dir, repo_dir};
use ffpr_data::{
    FlagGraph, GameData, LoadGameDataError, LoadScriptError, ManifestError, ScriptFileError,
    ScriptMapEdge, load_flag_graph, load_game_data, script_map_edges,
};
use ffpr_io::recording::calls::CallRecordingGameIO;
use ffpr_io::sim::{GameState, GameStateInit, SimGameIO};
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use ffpr_skills::battle::fight::{BattleHooks, FightOptions, RegularOptions, fight, regular};
use ffpr_skills::grind::{GrindContext, GrindOptions, GrindTarget, grind};
use ffpr_skills::interact::{
    InteractApproach, InteractOptions, InteractionKind, InteractionTarget, NavigateOverrides,
    interact_at,
};
use ffpr_skills::menu::{buy, change_job, leave_menu, optimize_equipment, save_game};
use ffpr_skills::move_::{
    BattleStepResult, FightHook, MoveBudget, MoveMode, NavigateOptions, PlanStart,
    ReadPositionOptions, SayHook, WalkTuning, create_move_session, navigate, read_position,
};
use ffpr_skills::recovery::{
    HealPartyOptions, InnTarget, RecoveryPointTarget, RestAtOptions, RestTarget, SleepAtInnOptions,
    UsePointOptions, heal_party, rest_at, sleep_at_inn, use_point,
};
use ffpr_skills::story::{
    AdvanceStoryOptions, ChoiceOption, advance_story, choose_option, read_scene,
};
use ffpr_skills::travel::{
    TravelLimits, TravelOptions, TravelToCellOptions, detour_to_cell, ensure_entry_transport,
    travel_to_cell, travel_to_map, walk_to_terrain,
};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::sim_io::{OpenSimGameOptions, SimStartPosition, open_sim_game};

/// Executor-facing skill names supported by the `skill-run` parity layer, in TS order.
pub const SUPPORTED_SKILLS: [&str; 23] = [
    "navigate",
    "travelToMap",
    "travelToCell",
    "detourToCell",
    "walkToTerrain",
    "ensureEntryTransport",
    "readPosition",
    "interactAt",
    "advanceStory",
    "chooseOption",
    "readScene",
    "regular",
    "fight",
    "healParty",
    "sleepAtInn",
    "usePoint",
    "restAt",
    "buy",
    "changeJob",
    "optimizeEquipment",
    "leaveMenu",
    "saveGame",
    "grind",
];

const INTERACTION_KINDS: [&str; 9] = [
    "chest",
    "hiddenItem",
    "npc",
    "event",
    "mechanism",
    "restorePoint",
    "savePoint",
    "shop",
    "trigger",
];

/// Executor-facing skill identifiers supported by the `skill-run` parity layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedSkill {
    Navigate,
    TravelToMap,
    TravelToCell,
    DetourToCell,
    WalkToTerrain,
    EnsureEntryTransport,
    ReadPosition,
    InteractAt,
    AdvanceStory,
    ChooseOption,
    ReadScene,
    Regular,
    Fight,
    HealParty,
    SleepAtInn,
    UsePoint,
    RestAt,
    Buy,
    ChangeJob,
    OptimizeEquipment,
    LeaveMenu,
    SaveGame,
    Grind,
}

impl SupportedSkill {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "navigate" => Some(Self::Navigate),
            "travelToMap" => Some(Self::TravelToMap),
            "travelToCell" => Some(Self::TravelToCell),
            "detourToCell" => Some(Self::DetourToCell),
            "walkToTerrain" => Some(Self::WalkToTerrain),
            "ensureEntryTransport" => Some(Self::EnsureEntryTransport),
            "readPosition" => Some(Self::ReadPosition),
            "interactAt" => Some(Self::InteractAt),
            "advanceStory" => Some(Self::AdvanceStory),
            "chooseOption" => Some(Self::ChooseOption),
            "readScene" => Some(Self::ReadScene),
            "regular" => Some(Self::Regular),
            "fight" => Some(Self::Fight),
            "healParty" => Some(Self::HealParty),
            "sleepAtInn" => Some(Self::SleepAtInn),
            "usePoint" => Some(Self::UsePoint),
            "restAt" => Some(Self::RestAt),
            "buy" => Some(Self::Buy),
            "changeJob" => Some(Self::ChangeJob),
            "optimizeEquipment" => Some(Self::OptimizeEquipment),
            "leaveMenu" => Some(Self::LeaveMenu),
            "saveGame" => Some(Self::SaveGame),
            "grind" => Some(Self::Grind),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Navigate => "navigate",
            Self::TravelToMap => "travelToMap",
            Self::TravelToCell => "travelToCell",
            Self::DetourToCell => "detourToCell",
            Self::WalkToTerrain => "walkToTerrain",
            Self::EnsureEntryTransport => "ensureEntryTransport",
            Self::ReadPosition => "readPosition",
            Self::InteractAt => "interactAt",
            Self::AdvanceStory => "advanceStory",
            Self::ChooseOption => "chooseOption",
            Self::ReadScene => "readScene",
            Self::Regular => "regular",
            Self::Fight => "fight",
            Self::HealParty => "healParty",
            Self::SleepAtInn => "sleepAtInn",
            Self::UsePoint => "usePoint",
            Self::RestAt => "restAt",
            Self::Buy => "buy",
            Self::ChangeJob => "changeJob",
            Self::OptimizeEquipment => "optimizeEquipment",
            Self::LeaveMenu => "leaveMenu",
            Self::SaveGame => "saveGame",
            Self::Grind => "grind",
        }
    }
}

/// One call in a skill scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillScenarioCall {
    pub skill: SupportedSkill,
    pub args: Map<String, Value>,
}

/// Fake-game parameters of a skill scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillScenarioSim {
    pub milliseconds_per_cell: f64,
    /// `None` covers both omitted and explicit `null` (both mean "use the map bands").
    pub encounters: Option<i64>,
    pub seed: i64,
    pub flag_graph: bool,
}

/// Parsed `skill-run` scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillScenario {
    pub game: String,
    pub start: String,
    pub map_id: Option<i64>,
    pub cell: Option<[i64; 2]>,
    pub sim: SkillScenarioSim,
    pub calls: Vec<SkillScenarioCall>,
}

fn require_record<'a>(
    value: Option<&'a Value>,
    label: &str,
) -> Result<&'a Map<String, Value>, String> {
    match value {
        Some(Value::Object(map)) => Ok(map),
        _ => Err(format!("{label} 要是 JSON 对象")),
    }
}

fn optional_record_ref<'a>(
    value: Option<&'a Value>,
    label: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match value {
        None => Ok(None),
        Some(value) => Ok(Some(require_record(Some(value), label)?)),
    }
}

fn optional_record(value: Option<&Value>, label: &str) -> Result<Map<String, Value>, String> {
    match optional_record_ref(value, label)? {
        Some(map) => Ok(map.clone()),
        None => Ok(Map::new()),
    }
}

fn require_string_value(value: Option<&Value>, label: &str) -> Result<String, String> {
    match value {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(format!("{label} 要是字符串")),
    }
}

fn optional_string_value(value: Option<&Value>, label: &str) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        _ => Err(format!("{label} 要是字符串")),
    }
}

fn optional_nullable_string_value(
    value: Option<&Value>,
    label: &str,
) -> Result<Option<Option<String>>, String> {
    match value {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => Ok(Some(Some(require_string_value(value, label)?))),
    }
}

fn optional_number_value(value: Option<&Value>, label: &str) -> Result<Option<f64>, String> {
    match value {
        None => Ok(None),
        Some(value) => match value {
            Value::Number(number) => number
                .as_f64()
                .filter(|number| number.is_finite())
                .map(Some)
                .ok_or_else(|| format!("{label} 要是有限数值")),
            _ => Err(format!("{label} 要是有限数值")),
        },
    }
}

fn optional_integer_value(value: Option<&Value>, label: &str) -> Result<Option<i64>, String> {
    let Some(number) = optional_number_value(value, label)? else {
        return Ok(None);
    };
    if number.fract() != 0.0 {
        return Err(format!("{label} 要是整数"));
    }
    if number < i64::MIN as f64 || number > i64::MAX as f64 {
        return Err(format!("{label} 要是整数"));
    }
    Ok(Some(number as i64))
}

fn require_integer_value(value: Option<&Value>, label: &str) -> Result<i64, String> {
    optional_integer_value(value, label)?.ok_or_else(|| format!("{label} 不能为空"))
}

fn optional_nullable_integer_value(
    value: Option<&Value>,
    label: &str,
) -> Result<Option<Option<i64>>, String> {
    match value {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => Ok(Some(Some(require_integer_value(value, label)?))),
    }
}

fn optional_boolean_value(value: Option<&Value>, label: &str) -> Result<Option<bool>, String> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        _ => Err(format!("{label} 要是 true 或 false")),
    }
}

fn require_cell_value(value: Option<&Value>, label: &str) -> Result<[i64; 2], String> {
    let Some(Value::Array(items)) = value else {
        return Err(format!("{label} 要是 [x, y] 两个整数"));
    };
    if items.len() != 2 {
        return Err(format!("{label} 要是 [x, y] 两个整数"));
    }
    let Some((first, second)) = items.first().zip(items.get(1)) else {
        return Err(format!("{label} 要是 [x, y] 两个整数"));
    };
    let x = require_integer_value(Some(first), &format!("{label}[0]"))?;
    let y = require_integer_value(Some(second), &format!("{label}[1]"))?;
    Ok([x, y])
}

fn optional_cell_value(value: Option<&Value>, label: &str) -> Result<Option<[i64; 2]>, String> {
    match value {
        None => Ok(None),
        Some(value) => Ok(Some(require_cell_value(Some(value), label)?)),
    }
}

fn parse_sim_options(value: Option<&Value>) -> Result<SkillScenarioSim, String> {
    let body = optional_record(value, "场景的 sim")?;
    let milliseconds_per_cell = optional_number_value(
        body.get("millisecondsPerCell"),
        "场景的 sim.millisecondsPerCell",
    )?;
    if let Some(value) = milliseconds_per_cell
        && value < 0.0
    {
        return Err("场景的 sim.millisecondsPerCell 不能为负数".to_owned());
    }
    let encounters = match body.get("encounters") {
        Some(Value::Null) => None,
        other => optional_integer_value(other, "场景的 sim.encounters")?,
    };
    if let Some(value) = encounters
        && value < 0
    {
        return Err("场景的 sim.encounters 不能为负数".to_owned());
    }
    let seed = optional_integer_value(body.get("seed"), "场景的 sim.seed")?;
    let flag_graph = optional_boolean_value(body.get("flagGraph"), "场景的 sim.flagGraph")?;
    Ok(SkillScenarioSim {
        milliseconds_per_cell: milliseconds_per_cell.unwrap_or(20.0),
        encounters,
        seed: seed.unwrap_or(1),
        flag_graph: flag_graph.unwrap_or(true),
    })
}

fn parse_skill_scenario_at(value: &Value, path: &str) -> Result<SkillScenario, String> {
    let root = require_record(Some(value), &format!("{path} 的顶层"))?;
    let game = optional_string_value(root.get("game"), &format!("{path} 的 game"))?
        .unwrap_or_else(|| "ff5".to_owned());
    if game.is_empty() {
        return Err(format!("{path} 的 game 不能为空"));
    }
    let start = optional_string_value(root.get("start"), &format!("{path} 的 start"))?
        .unwrap_or_else(|| "new".to_owned());
    if start.is_empty() {
        return Err(format!("{path} 的 start 不能为空"));
    }
    let map_id = optional_integer_value(root.get("mapId"), &format!("{path} 的 mapId"))?;
    let cell = optional_cell_value(root.get("cell"), &format!("{path} 的 cell"))?;
    if map_id.is_some() != cell.is_some() {
        return Err(format!("{path} 的 mapId 和 cell 要一起写"));
    }
    let Some(Value::Array(raw_calls)) = root.get("calls") else {
        return Err(format!("{path} 的 calls 要是数组"));
    };
    let mut calls = Vec::with_capacity(raw_calls.len());
    for (index, entry) in raw_calls.iter().enumerate() {
        let body = require_record(Some(entry), &format!("{path} 的 calls[{index}]"))?;
        let skill_raw = require_string_value(
            body.get("skill"),
            &format!("{path} 的 calls[{index}].skill"),
        )?;
        let Some(skill) = SupportedSkill::parse(&skill_raw) else {
            return Err(format!(
                "{path} 的 calls[{index}] 技能「{skill_raw}」不在 skill-run 支持范围：{}",
                SUPPORTED_SKILLS.join("、")
            ));
        };
        let args = optional_record(body.get("args"), &format!("{path} 的 calls[{index}].args"))?;
        calls.push(SkillScenarioCall { skill, args });
    }
    Ok(SkillScenario {
        game,
        start,
        map_id,
        cell,
        sim: parse_sim_options(root.get("sim"))?,
        calls,
    })
}

/// Parses a scenario JSON value, mirroring `parseSkillScenario` in `skill-run.ts`.
pub fn parse_skill_scenario(value: &Value) -> Result<SkillScenario, String> {
    parse_skill_scenario_at(value, "场景")
}

fn optional_string_or_number(
    value: Option<&Value>,
    label: &str,
) -> Result<Option<ChoiceOption>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(ChoiceOption::Text(text.clone()))),
        Some(Value::Number(number)) => {
            let Some(number) = number.as_f64().filter(|value| value.is_finite()) else {
                return Err(format!("{label} 要是有限数值或字符串"));
            };
            if number.fract() == 0.0 && number >= i64::MIN as f64 && number <= i64::MAX as f64 {
                Ok(Some(ChoiceOption::Index(number as i64)))
            } else {
                Err(format!("{label} 要是整数"))
            }
        }
        _ => Err(format!("{label} 要是数值或字符串")),
    }
}

fn interaction_kind_of(raw: &str) -> Option<InteractionKind> {
    match raw {
        "chest" => Some(InteractionKind::Chest),
        "hiddenItem" => Some(InteractionKind::HiddenItem),
        "npc" => Some(InteractionKind::Npc),
        "event" => Some(InteractionKind::Event),
        "mechanism" => Some(InteractionKind::Mechanism),
        "restorePoint" => Some(InteractionKind::RestorePoint),
        "savePoint" => Some(InteractionKind::SavePoint),
        "shop" => Some(InteractionKind::Shop),
        "trigger" => Some(InteractionKind::Trigger),
        _ => None,
    }
}

fn parse_interaction_target(
    value: Option<&Value>,
    label: &str,
) -> Result<InteractionTarget, String> {
    let body = require_record(value, label)?;
    let kind_raw = require_string_value(body.get("kind"), &format!("{label}.kind"))?;
    if !INTERACTION_KINDS.contains(&kind_raw.as_str()) {
        return Err(format!("{label}.kind「{kind_raw}」不是已知交互对象类型"));
    }
    let Some(kind) = interaction_kind_of(&kind_raw) else {
        return Err(format!("{label}.kind「{kind_raw}」不是已知交互对象类型"));
    };
    let map_id = require_integer_value(body.get("mapId"), &format!("{label}.mapId"))?;
    let cell = require_cell_value(body.get("cell"), &format!("{label}.cell"))?;
    let entity_id =
        optional_nullable_integer_value(body.get("entityId"), &format!("{label}.entityId"))?;
    let flag_id = optional_nullable_integer_value(body.get("flagId"), &format!("{label}.flagId"))?;
    let name = optional_nullable_string_value(body.get("name"), &format!("{label}.name"))?;
    let content = optional_nullable_string_value(body.get("content"), &format!("{label}.content"))?;
    let accept_action_direction = optional_nullable_integer_value(
        body.get("acceptActionDirection"),
        &format!("{label}.acceptActionDirection"),
    )?;
    Ok(InteractionTarget {
        kind,
        map_id,
        cell,
        entity_id,
        flag_id,
        name,
        content,
        accept_action_direction,
    })
}

fn parse_inn_target(value: Option<&Value>, label: &str) -> Result<InnTarget, String> {
    let body = require_record(value, label)?;
    let map_id = require_integer_value(body.get("mapId"), &format!("{label}.mapId"))?;
    let cell = require_cell_value(body.get("cell"), &format!("{label}.cell"))?;
    let entity_id =
        optional_nullable_integer_value(body.get("entityId"), &format!("{label}.entityId"))?;
    let name = optional_nullable_string_value(body.get("name"), &format!("{label}.name"))?;
    let choice = optional_string_or_number(body.get("choice"), &format!("{label}.choice"))?;
    Ok(InnTarget {
        map_id,
        cell,
        entity_id,
        name,
        choice,
    })
}

fn parse_point_target(value: Option<&Value>, label: &str) -> Result<RecoveryPointTarget, String> {
    let body = require_record(value, label)?;
    let kind = require_string_value(body.get("kind"), &format!("{label}.kind"))?;
    if kind != "save" && kind != "restore" {
        return Err(format!("{label}.kind 要是 save 或 restore"));
    }
    if kind == "save" {
        let map_id = require_integer_value(body.get("mapId"), &format!("{label}.mapId"))?;
        let cell = require_cell_value(body.get("cell"), &format!("{label}.cell"))?;
        let name = optional_nullable_string_value(body.get("name"), &format!("{label}.name"))?;
        return Ok(RecoveryPointTarget::Save { map_id, cell, name });
    }
    let map_id = require_integer_value(body.get("mapId"), &format!("{label}.mapId"))?;
    let cell = require_cell_value(body.get("cell"), &format!("{label}.cell"))?;
    let entity_id =
        optional_nullable_integer_value(body.get("entityId"), &format!("{label}.entityId"))?;
    let name = optional_nullable_string_value(body.get("name"), &format!("{label}.name"))?;
    let choice = optional_string_or_number(body.get("choice"), &format!("{label}.choice"))?;
    Ok(RecoveryPointTarget::Restore {
        map_id,
        cell,
        entity_id,
        name,
        choice,
    })
}

fn parse_rest_target(value: Option<&Value>, label: &str) -> Result<RestTarget, String> {
    let body = require_record(value, label)?;
    let kind = require_string_value(body.get("kind"), &format!("{label}.kind"))?;
    if kind == "inn" {
        let inn = parse_inn_target(Some(&Value::Object(body.clone())), label)?;
        return Ok(RestTarget::Inn {
            map_id: inn.map_id,
            cell: inn.cell,
            entity_id: inn.entity_id,
            name: inn.name,
            choice: inn.choice,
        });
    }
    if kind == "save" || kind == "restore" {
        return Ok(
            match parse_point_target(Some(&Value::Object(body.clone())), label)? {
                RecoveryPointTarget::Save { map_id, cell, name } => {
                    RestTarget::Save { map_id, cell, name }
                }
                RecoveryPointTarget::Restore {
                    map_id,
                    cell,
                    entity_id,
                    name,
                    choice,
                } => RestTarget::Restore {
                    map_id,
                    cell,
                    entity_id,
                    name,
                    choice,
                },
            },
        );
    }
    Err(format!("{label}.kind 要是 inn、save 或 restore"))
}

fn rest_target_to_inn_target(target: RestTarget) -> InnTarget {
    match target {
        RestTarget::Inn {
            map_id,
            cell,
            entity_id,
            name,
            choice,
        }
        | RestTarget::Restore {
            map_id,
            cell,
            entity_id,
            name,
            choice,
        } => InnTarget {
            map_id,
            cell,
            entity_id,
            name,
            choice,
        },
        RestTarget::Save { map_id, cell, name } => InnTarget {
            map_id,
            cell,
            entity_id: None,
            name,
            choice: None,
        },
    }
}

/// Integer array parser used by grind targets and missable ids.
fn parse_integer_array(value: Option<&Value>, label: &str) -> Result<Vec<i64>, String> {
    let Some(Value::Array(items)) = value else {
        return Err(format!("{label} 要是整数数组"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        out.push(require_integer_value(
            Some(item),
            &format!("{label}[{index}]"),
        )?);
    }
    Ok(out)
}

/// Parses the `grind` target list (`parseGrindTargets` in `skill-run.ts`).
pub fn parse_grind_targets(value: Option<&Value>, label: &str) -> Result<Vec<GrindTarget>, String> {
    let Some(Value::Array(items)) = value else {
        return Err(format!("{label} 要是数组"));
    };
    let mut targets = Vec::with_capacity(items.len());
    for (index, entry) in items.iter().enumerate() {
        let body = require_record(Some(entry), &format!("{label}[{index}]"))?;
        let kind = require_string_value(body.get("kind"), &format!("{label}[{index}].kind"))?;
        let target = match kind.as_str() {
            "battles" => GrindTarget::Battles {
                count: require_integer_value(
                    body.get("count"),
                    &format!("{label}[{index}].count"),
                )?,
            },
            "level" => GrindTarget::Level {
                level: require_integer_value(
                    body.get("level"),
                    &format!("{label}[{index}].level"),
                )?,
            },
            "gil" => GrindTarget::Gil {
                amount: require_integer_value(
                    body.get("amount"),
                    &format!("{label}[{index}].amount"),
                )?,
            },
            "bestiary" => GrindTarget::Bestiary {
                monster_ids: parse_integer_array(
                    body.get("monsterIds"),
                    &format!("{label}[{index}].monsterIds"),
                )?,
            },
            "blueMagic" => GrindTarget::BlueMagic {
                magic_ids: parse_integer_array(
                    body.get("magicIds"),
                    &format!("{label}[{index}].magicIds"),
                )?,
            },
            _ => {
                return Err(format!("{label}[{index}].kind「{kind}」不是已知刷级目标"));
            }
        };
        targets.push(target);
    }
    Ok(targets)
}

/// Parses the `grind` options object (`parseGrindOptions` in `skill-run.ts`).
pub fn parse_grind_options<'a>(
    value: Option<&Value>,
    label: &str,
) -> Result<GrindOptions<'a>, String> {
    let body = require_record(value, label)?;
    let map_id = require_integer_value(body.get("mapId"), &format!("{label}.mapId"))?;
    let area_id =
        optional_nullable_integer_value(body.get("areaId"), &format!("{label}.areaId"))?.flatten();
    let max_minutes =
        optional_number_value(body.get("maxMinutes"), &format!("{label}.maxMinutes"))?;
    let max_battles =
        optional_integer_value(body.get("maxBattles"), &format!("{label}.maxBattles"))?;
    let max_no_progress_battles = optional_integer_value(
        body.get("maxNoProgressBattles"),
        &format!("{label}.maxNoProgressBattles"),
    )?;
    let max_blocked_steps = optional_integer_value(
        body.get("maxBlockedSteps"),
        &format!("{label}.maxBlockedSteps"),
    )?;
    let rest_hp_percent =
        optional_number_value(body.get("restHpPercent"), &format!("{label}.restHpPercent"))?;
    let rest_mp_percent =
        optional_number_value(body.get("restMpPercent"), &format!("{label}.restMpPercent"))?;
    let bestiary_defer_battles = optional_integer_value(
        body.get("bestiaryDeferBattles"),
        &format!("{label}.bestiaryDeferBattles"),
    )?;
    let bestiary_missable_minutes = optional_number_value(
        body.get("bestiaryMissableMinutes"),
        &format!("{label}.bestiaryMissableMinutes"),
    )?;
    let inn = match body.get("inn") {
        None | Some(Value::Null) => None,
        Some(value) => Some(rest_target_to_inn_target(parse_rest_target(
            Some(value),
            &format!("{label}.inn"),
        )?)),
    };
    let missable_monster_ids = match body.get("missableMonsterIds") {
        None => None,
        Some(value) => Some(parse_integer_array(
            Some(value),
            &format!("{label}.missableMonsterIds"),
        )?),
    };
    let targets = parse_grind_targets(body.get("targets"), &format!("{label}.targets"))?;
    Ok(GrindOptions {
        map_id,
        area_id,
        targets,
        max_minutes,
        max_battles,
        max_no_progress_battles,
        max_blocked_steps,
        rest_hp_percent,
        rest_mp_percent,
        inn,
        bestiary_defer_battles,
        bestiary_missable_minutes,
        missable_monster_ids,
        battle: None,
        session: None,
        say: None,
    })
}

fn parse_move_mode(value: Option<&Value>, label: &str) -> Result<Option<MoveMode>, String> {
    let Some(raw) = optional_string_value(value, label)? else {
        return Ok(None);
    };
    let mode = match raw.as_str() {
        "walk" => MoveMode::Walk,
        "ship" => MoveMode::Ship,
        "flying" => MoveMode::Flying,
        _ => return Err(format!("{label} 要是 walk、ship 或 flying")),
    };
    Ok(Some(mode))
}

fn parse_plan_start(value: Option<&Value>, label: &str) -> Result<Option<PlanStart>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let body = require_record(Some(value), label)?;
    let cell = require_cell_value(body.get("cell"), &format!("{label}.cell"))?;
    let layer = optional_nullable_integer_value(body.get("layer"), &format!("{label}.layer"))?
        .map(|inner| inner.map(|value| value as i32));
    Ok(Some(PlanStart {
        cell,
        layer: layer.flatten(),
    }))
}

fn parse_move_budget(value: Option<&Value>, label: &str) -> Result<Option<MoveBudget>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let body = require_record(Some(value), label)?;
    let max_plans = optional_integer_value(body.get("maxPlans"), &format!("{label}.maxPlans"))?;
    let max_turns = optional_integer_value(body.get("maxTurns"), &format!("{label}.maxTurns"))?;
    let time_limit_ms =
        optional_integer_value(body.get("timeLimitMs"), &format!("{label}.timeLimitMs"))?
            .map(|value| value.max(0) as u64);
    let world_time_limit_ms = optional_integer_value(
        body.get("worldTimeLimitMs"),
        &format!("{label}.worldTimeLimitMs"),
    )?
    .map(|value| value.max(0) as u64);
    let stall_limit =
        optional_integer_value(body.get("stallLimit"), &format!("{label}.stallLimit"))?;
    let carry_repeat_limit = optional_integer_value(
        body.get("carryRepeatLimit"),
        &format!("{label}.carryRepeatLimit"),
    )?;
    let carry_total_limit = optional_integer_value(
        body.get("carryTotalLimit"),
        &format!("{label}.carryTotalLimit"),
    )?;
    let story_interrupt_limit = optional_integer_value(
        body.get("storyInterruptLimit"),
        &format!("{label}.storyInterruptLimit"),
    )?;
    let story_map_limit =
        optional_integer_value(body.get("storyMapLimit"), &format!("{label}.storyMapLimit"))?;
    let event_try_count =
        optional_integer_value(body.get("eventTryCount"), &format!("{label}.eventTryCount"))?;
    let event_try_wait_ms = optional_integer_value(
        body.get("eventTryWaitMs"),
        &format!("{label}.eventTryWaitMs"),
    )?
    .map(|value| value.max(0) as u64);
    let npc_wait_count =
        optional_integer_value(body.get("npcWaitCount"), &format!("{label}.npcWaitCount"))?;
    let npc_wait_ms = optional_integer_value(body.get("npcWaitMs"), &format!("{label}.npcWaitMs"))?
        .map(|value| value.max(0) as u64);
    Ok(Some(MoveBudget {
        max_plans,
        max_turns,
        time_limit_ms,
        world_time_limit_ms,
        stall_limit,
        carry_repeat_limit,
        carry_total_limit,
        story_interrupt_limit,
        story_map_limit,
        event_try_count,
        event_try_wait_ms,
        npc_wait_count,
        npc_wait_ms,
    }))
}

fn parse_walk_tuning(value: Option<&Value>, label: &str) -> Result<WalkTuning, String> {
    let Some(value) = value else {
        return Ok(WalkTuning::default());
    };
    let body = require_record(Some(value), label)?;
    let timeout_ms = optional_integer_value(body.get("timeoutMs"), &format!("{label}.timeoutMs"))?
        .map(|value| value.max(0) as u64);
    let blocked_ms = optional_integer_value(body.get("blockedMs"), &format!("{label}.blockedMs"))?
        .map(|value| value.max(0) as u64);
    let turn_lead = optional_number_value(body.get("turnLead"), &format!("{label}.turnLead"))?;
    let event_poll_ms =
        optional_integer_value(body.get("eventPollMs"), &format!("{label}.eventPollMs"))?
            .map(|value| value.max(0) as u64);
    let event_wait_ms =
        optional_integer_value(body.get("eventWaitMs"), &format!("{label}.eventWaitMs"))?
            .map(|value| value.max(0) as u64);
    let ride_ms = optional_integer_value(body.get("rideMs"), &format!("{label}.rideMs"))?
        .map(|value| value.max(0) as u64);
    let ride_poll_ms =
        optional_integer_value(body.get("ridePollMs"), &format!("{label}.ridePollMs"))?
            .map(|value| value.max(0) as u64);
    let mut dangers = Vec::new();
    if let Some(Value::Array(items)) = body.get("dangers") {
        for (index, item) in items.iter().enumerate() {
            dangers.push(require_cell_value(
                Some(item),
                &format!("{label}.dangers[{index}]"),
            )?);
        }
    }
    Ok(WalkTuning {
        timeout_ms,
        blocked_ms,
        turn_lead,
        event_poll_ms,
        event_wait_ms,
        ride_ms,
        ride_poll_ms,
        dangers,
    })
}

fn parse_navigate_options<'a>(
    value: Option<&Value>,
    label: &str,
    data: &'a GameData,
) -> Result<NavigateOptions<'a>, String> {
    let body = optional_record_ref(value, label)?;
    let mut options = NavigateOptions::new(data);
    let Some(body) = body else {
        return Ok(options);
    };
    options.mode = parse_move_mode(body.get("mode"), &format!("{label}.mode"))?;
    options.start = parse_plan_start(body.get("start"), &format!("{label}.start"))?;
    options.world_radius =
        optional_integer_value(body.get("worldRadius"), &format!("{label}.worldRadius"))?;
    options.max_world_windows = optional_integer_value(
        body.get("maxWorldWindows"),
        &format!("{label}.maxWorldWindows"),
    )?;
    options.expected_map_id =
        optional_integer_value(body.get("expectedMapId"), &format!("{label}.expectedMapId"))?;
    options.budget = parse_move_budget(body.get("budget"), &format!("{label}.budget"))?;
    options.walk = parse_walk_tuning(body.get("walk"), &format!("{label}.walk"))?;
    options.label = optional_string_value(body.get("label"), &format!("{label}.label"))?;
    options.save_slot = optional_integer_value(body.get("saveSlot"), &format!("{label}.saveSlot"))?;
    options.flee = optional_boolean_value(body.get("flee"), &format!("{label}.flee"))?;
    Ok(options)
}

fn parse_navigate_overrides<'a>(
    value: Option<&Value>,
    label: &str,
) -> Result<Option<NavigateOverrides<'a>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let body = require_record(Some(value), label)?;
    let options = NavigateOverrides {
        mode: parse_move_mode(body.get("mode"), &format!("{label}.mode"))?,
        start: parse_plan_start(body.get("start"), &format!("{label}.start"))?,
        world_radius: optional_integer_value(
            body.get("worldRadius"),
            &format!("{label}.worldRadius"),
        )?,
        max_world_windows: optional_integer_value(
            body.get("maxWorldWindows"),
            &format!("{label}.maxWorldWindows"),
        )?,
        expected_map_id: optional_integer_value(
            body.get("expectedMapId"),
            &format!("{label}.expectedMapId"),
        )?,
        budget: parse_move_budget(body.get("budget"), &format!("{label}.budget"))?,
        walk: parse_walk_tuning(body.get("walk"), &format!("{label}.walk"))?,
        label: optional_string_value(body.get("label"), &format!("{label}.label"))?,
        save_slot: optional_integer_value(body.get("saveSlot"), &format!("{label}.saveSlot"))?,
        flee: optional_boolean_value(body.get("flee"), &format!("{label}.flee"))?,
        ..NavigateOverrides::default()
    };
    Ok(Some(options))
}

struct SkillContext<'a> {
    data: &'a GameData,
    graph: Option<&'a FlagGraph>,
    script_edges: &'a [ScriptMapEdge],
    #[allow(dead_code)]
    game: &'a str,
}

/// Parses `travelTo*` options into `TravelOptions`, injecting data and script edges.
fn travel_options<'a>(
    value: Option<&Value>,
    label: &str,
    context: &SkillContext<'a>,
) -> Result<TravelOptions<'a>, String> {
    let body = optional_record_ref(value, label)?;
    let mut options = TravelOptions::new(context.data);
    options.script_edges = context.script_edges.to_vec();
    let Some(body) = body else {
        return Ok(options);
    };
    if let Some(limits) = body.get("limits") {
        let limits_body = require_record(Some(limits), &format!("{label}.limits"))?;
        options.limits = Some(TravelLimits {
            max_hops: optional_integer_value(
                limits_body.get("maxHops"),
                &format!("{label}.limits.maxHops"),
            )?,
            max_minutes: optional_number_value(
                limits_body.get("maxMinutes"),
                &format!("{label}.limits.maxMinutes"),
            )?,
            max_story_redirects: optional_integer_value(
                limits_body.get("maxStoryRedirects"),
                &format!("{label}.limits.maxStoryRedirects"),
            )?,
        });
    }
    options.goal = match body.get("goal") {
        None | Some(Value::Null) => None,
        other => Some(require_cell_value(other, &format!("{label}.goal"))?),
    };
    options.goal_layer =
        optional_nullable_integer_value(body.get("goalLayer"), &format!("{label}.goalLayer"))?
            .flatten()
            .map(|value| value as i32);
    options.mode = parse_move_mode(body.get("mode"), &format!("{label}.mode"))?;
    options.save_slot = optional_integer_value(body.get("saveSlot"), &format!("{label}.saveSlot"))?;
    options.flee = optional_boolean_value(body.get("flee"), &format!("{label}.flee"))?;
    options.step_event_cells = match body.get("stepEventCells") {
        Some(Value::Array(items)) => {
            let mut cells = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                cells.push(require_cell_value(
                    Some(item),
                    &format!("{label}.stepEventCells[{index}]"),
                )?);
            }
            Some(cells)
        }
        _ => None,
    };
    Ok(options)
}

fn leave_battle_open_hook<'a>() -> FightHook<'a> {
    FightHook::new(|| {
        Box::pin(async {
            Ok(BattleStepResult {
                ok: false,
                detail: "场景把战斗留在画面上,交给下一步".to_owned(),
            })
        })
    })
}

fn optional_nonnegative_u64(value: Option<&Value>, label: &str) -> Result<Option<u64>, String> {
    Ok(optional_number_value(value, label)?.map(|number| {
        let truncated = number.trunc();
        if truncated <= 0.0 {
            0
        } else {
            truncated as u64
        }
    }))
}

fn optional_number_to_u64(value: Option<&Value>, label: &str) -> Result<Option<u64>, String> {
    optional_nonnegative_u64(value, label)
}

async fn invoke_skill<'a>(
    io: &'a dyn GameIO,
    skill: SupportedSkill,
    args: &Map<String, Value>,
    context: &SkillContext<'a>,
    cancel: &'a CancellationToken,
) -> Result<Value, String> {
    match skill {
        SupportedSkill::Navigate => {
            let goal = require_cell_value(args.get("goal"), "navigate.args.goal")?;
            let leave_battle_open = optional_boolean_value(
                args.get("leaveBattleOpen"),
                "navigate.args.leaveBattleOpen",
            )?;
            let mut options =
                parse_navigate_options(args.get("options"), "navigate.args.options", context.data)?;
            if leave_battle_open == Some(true) {
                options.fight = Some(leave_battle_open_hook());
            }
            let result = navigate(io, cancel, goal, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::TravelToMap => {
            let map_id = require_integer_value(args.get("mapId"), "travelToMap.args.mapId")?;
            let options = travel_options(args.get("options"), "travelToMap.args.options", context)?;
            let result = travel_to_map(io, cancel, map_id, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::TravelToCell => {
            let goal = require_cell_value(args.get("goal"), "travelToCell.args.goal")?;
            let options =
                travel_options(args.get("options"), "travelToCell.args.options", context)?;
            let map_id =
                match optional_record_ref(args.get("options"), "travelToCell.args.options")? {
                    Some(body) => optional_integer_value(
                        body.get("mapId"),
                        "travelToCell.args.options.mapId",
                    )?,
                    None => None,
                };
            let result = travel_to_cell(io, cancel, goal, TravelToCellOptions { options, map_id })
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::DetourToCell => {
            let goal = require_cell_value(args.get("goal"), "detourToCell.args.goal")?;
            let options =
                travel_options(args.get("options"), "detourToCell.args.options", context)?;
            let result = detour_to_cell(io, cancel, goal, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::WalkToTerrain => {
            let goal = require_cell_value(args.get("goal"), "walkToTerrain.args.goal")?;
            let options =
                travel_options(args.get("options"), "walkToTerrain.args.options", context)?;
            let mut session = create_move_session();
            let say = SayHook::new(|_| {});
            let result = walk_to_terrain(io, cancel, goal, &options, &mut session, &say, None)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::EnsureEntryTransport => {
            let map_id =
                require_integer_value(args.get("mapId"), "ensureEntryTransport.args.mapId")?;
            let cell = require_cell_value(args.get("cell"), "ensureEntryTransport.args.cell")?;
            let options = travel_options(
                args.get("options"),
                "ensureEntryTransport.args.options",
                context,
            )?;
            let mut session = create_move_session();
            let say = SayHook::new(|_| {});
            let result =
                ensure_entry_transport(io, cancel, &options, &mut session, &say, map_id, cell)
                    .await
                    .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::ReadPosition => {
            let timeout_ms =
                optional_number_to_u64(args.get("timeoutMs"), "readPosition.args.timeoutMs")?;
            let poll_ms = optional_number_to_u64(args.get("pollMs"), "readPosition.args.pollMs")?;
            let stable_reads =
                optional_number_to_u64(args.get("stableReads"), "readPosition.args.stableReads")?
                    .map(|value| value.max(1) as usize);
            let result = read_position(
                io,
                cancel,
                ReadPositionOptions {
                    timeout_ms,
                    poll_ms,
                    stable_reads,
                },
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::InteractAt => {
            let target = parse_interaction_target(args.get("target"), "interactAt.args.target")?;
            let body = optional_record_ref(args.get("options"), "interactAt.args.options")?;
            let mut options = InteractOptions::new(context.data);
            if let Some(body) = body {
                if let Some(approach) =
                    optional_string_value(body.get("approach"), "interactAt.args.options.approach")?
                {
                    options.approach = Some(match approach.as_str() {
                        "on-target" => InteractApproach::OnTarget,
                        _ => InteractApproach::Adjacent,
                    });
                }
                options.move_ =
                    parse_navigate_overrides(body.get("move"), "interactAt.args.options.move")?;
                options.max_stands = optional_integer_value(
                    body.get("maxStands"),
                    "interactAt.args.options.maxStands",
                )?
                .map(|value| value.max(1) as usize);
            }
            let result = interact_at(io, cancel, target, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::AdvanceStory => {
            let options = AdvanceStoryOptions {
                page_ms: optional_number_to_u64(args.get("pageMs"), "advanceStory.args.pageMs")?,
                timeout_ms: optional_number_to_u64(
                    args.get("timeoutMs"),
                    "advanceStory.args.timeoutMs",
                )?,
                stuck_ms: optional_number_to_u64(args.get("stuckMs"), "advanceStory.args.stuckMs")?,
            };
            let result = advance_story(io, options, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::ChooseOption => {
            let option = optional_string_or_number(args.get("option"), "chooseOption.args.option")?
                .ok_or_else(|| "chooseOption.args.option 不能为空".to_owned())?;
            let result = choose_option(io, option, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::ReadScene => {
            let result = read_scene(io, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::Regular => {
            let flee = optional_boolean_value(args.get("flee"), "regular.args.flee")?;
            let slot = optional_integer_value(args.get("slot"), "regular.args.slot")?;
            let hooks = BattleHooks::default();
            let result = regular(io, &hooks, None, slot, RegularOptions { flee }, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::Fight => {
            let plan = match args.get("plan") {
                Some(value) => value.clone(),
                None => json!({}),
            };
            let timeout = optional_number_value(args.get("timeout"), "fight.args.timeout")?;
            let say = None;
            let result = fight(
                io,
                &plan,
                timeout,
                say,
                None,
                FightOptions::default(),
                cancel,
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::HealParty => {
            let options = HealPartyOptions {
                full_hp_percent: optional_integer_value(
                    args.get("fullHpPercent"),
                    "healParty.args.fullHpPercent",
                )?,
                minimum_hp_percent: optional_integer_value(
                    args.get("minimumHpPercent"),
                    "healParty.args.minimumHpPercent",
                )?,
                mp_reserve_percent: optional_integer_value(
                    args.get("mpReservePercent"),
                    "healParty.args.mpReservePercent",
                )?,
                item_hp_percent: optional_integer_value(
                    args.get("itemHpPercent"),
                    "healParty.args.itemHpPercent",
                )?,
                emergency_hp_percent: optional_integer_value(
                    args.get("emergencyHpPercent"),
                    "healParty.args.emergencyHpPercent",
                )?,
                ether_mp_percent: optional_integer_value(
                    args.get("etherMpPercent"),
                    "healParty.args.etherMpPercent",
                )?,
                tent_mp_percent: optional_integer_value(
                    args.get("tentMpPercent"),
                    "healParty.args.tentMpPercent",
                )?,
                allow_tent: optional_boolean_value(
                    args.get("allowTent"),
                    "healParty.args.allowTent",
                )?,
                attempts: optional_integer_value(args.get("attempts"), "healParty.args.attempts")?,
                wait_for_battle_end: optional_boolean_value(
                    args.get("waitForBattleEnd"),
                    "healParty.args.waitForBattleEnd",
                )?,
                say: None,
                report: None,
            };
            let result = heal_party(io, options, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::SleepAtInn => {
            let target = parse_inn_target(args.get("target"), "sleepAtInn.args.target")?;
            let body = optional_record_ref(args.get("options"), "sleepAtInn.args.options")?;
            let mut options = SleepAtInnOptions::new(context.data);
            if let Some(body) = body {
                options.move_ =
                    parse_navigate_overrides(body.get("move"), "sleepAtInn.args.options.move")?;
                options.wait_ms =
                    optional_number_to_u64(body.get("waitMs"), "sleepAtInn.args.options.waitMs")?;
            }
            let result = sleep_at_inn(io, cancel, target, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::UsePoint => {
            let target = parse_point_target(args.get("target"), "usePoint.args.target")?;
            let body = optional_record_ref(args.get("options"), "usePoint.args.options")?;
            let mut options = UsePointOptions::new(context.data);
            options.graph = context.graph;
            if let Some(body) = body {
                options.move_ =
                    parse_navigate_overrides(body.get("move"), "usePoint.args.options.move")?;
            }
            let result = use_point(io, cancel, target, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::RestAt => {
            let target = parse_rest_target(args.get("target"), "restAt.args.target")?;
            let body = optional_record_ref(args.get("options"), "restAt.args.options")?;
            let mut options = RestAtOptions::new(context.data);
            options.graph = context.graph;
            if let Some(body) = body {
                options.move_ =
                    parse_navigate_overrides(body.get("move"), "restAt.args.options.move")?;
            }
            let result = rest_at(io, cancel, target, options)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::Buy => {
            let product = require_string_value(args.get("product"), "buy.args.product")?;
            let count = optional_integer_value(args.get("count"), "buy.args.count")?.unwrap_or(1);
            let result = buy(io, &product, Some(count), cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::ChangeJob => {
            let member = require_string_value(args.get("member"), "changeJob.args.member")?;
            let job = require_string_value(args.get("job"), "changeJob.args.job")?;
            let result = change_job(io, &member, &job, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::OptimizeEquipment => {
            let result = optimize_equipment(io, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::LeaveMenu => {
            let result = leave_menu(io, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::SaveGame => {
            let timer = optional_number_value(
                args.get("timerMinSeconds"),
                "saveGame.args.timerMinSeconds",
            )?;
            let timer_min_seconds = timer.map(|number| {
                let truncated = number.trunc();
                if truncated <= 0.0 {
                    0
                } else {
                    truncated as u64
                }
            });
            let result = save_game(io, timer_min_seconds, cancel)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        SupportedSkill::Grind => {
            let options = parse_grind_options(args.get("options"), "grind.args.options")?;
            let result = grind(io, cancel, options, GrindContext::new(context.data))
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
    }
}

fn is_missing_manifest(error: &ManifestError) -> bool {
    match error {
        ManifestError::MissingDirectory { .. } | ManifestError::MissingManifest { .. } => true,
        ManifestError::ReadDirectory { source, .. }
        | ManifestError::ReadManifest { source, .. } => source.kind() == ErrorKind::NotFound,
        _ => false,
    }
}

fn is_missing_game_data(error: &LoadGameDataError) -> bool {
    match error {
        LoadGameDataError::MissingGameData { .. } | LoadGameDataError::MissingMapsDir { .. } => {
            true
        }
        LoadGameDataError::ReadGameData { source, .. }
        | LoadGameDataError::ReadMapsDir { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadGameDataError::Manifest(error) => is_missing_manifest(error),
        _ => false,
    }
}

fn is_missing_script_error(error: &LoadScriptError) -> bool {
    match error {
        LoadScriptError::ReadScriptNames { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadScriptError::Manifest(error) => is_missing_manifest(error),
        LoadScriptError::GameData(error) => is_missing_game_data(error),
        LoadScriptError::ScriptFiles(error) => match error {
            ScriptFileError::Manifest(error) => is_missing_manifest(error),
            ScriptFileError::ReadDirectory { source, .. }
            | ScriptFileError::ReadFile { source, .. } => source.kind() == ErrorKind::NotFound,
            _ => false,
        },
        _ => false,
    }
}

async fn load_runtime(
    game: &str,
    want_graph: bool,
    env: &Env,
) -> anyhow::Result<(Arc<GameData>, Option<FlagGraph>)> {
    let data_env = env.clone();
    let data_game = game.to_owned();
    let data = tokio::task::spawn_blocking(move || load_game_data(&data_game, &data_env))
        .await
        .map_err(|error| anyhow!("装载游戏数据任务失败：{error}"))?
        .map_err(|error| anyhow!(error.to_string()))?;
    if !want_graph {
        return Ok((data, None));
    }
    let graph_env = env.clone();
    let graph_game = game.to_owned();
    let loaded_graph: Option<FlagGraph> =
        match tokio::task::spawn_blocking(move || load_flag_graph(&graph_game, &graph_env))
            .await
            .map_err(|error| anyhow!("装载旗标图任务失败：{error}"))?
        {
            Ok(graph) => Some(graph),
            Err(error) if is_missing_script_error(&error) => None,
            Err(error) => return Err(anyhow!(error.to_string())),
        };
    Ok((data, loaded_graph))
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn resolve_start_path(start: &str, env: &Env) -> PathBuf {
    let path = Path::new(start);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if start.starts_with("../") {
        return repo_dir().join(path);
    }
    deps_dir(env).join(path)
}

async fn read_scenario_file(path: &Path) -> anyhow::Result<SkillScenario> {
    let path_str = path.to_string_lossy().into_owned();
    let body = tokio::fs::read_to_string(path)
        .await
        .map_err(|error| anyhow!("读不了技能场景 {path_str}：{error}"))?;
    let parsed = serde_json::from_str::<Value>(&body)
        .map_err(|error| anyhow!("读不懂技能场景 {path_str} 的 JSON：{error}"))?;
    parse_skill_scenario_at(&parsed, &path_str).map_err(|message| anyhow!(message))
}

async fn load_snapshot_state(path: &Path, path_str: &str, game: &str) -> anyhow::Result<GameState> {
    let body = tokio::fs::read_to_string(path).await.map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            anyhow!("找不到技能场景的起始终局快照 {path_str}")
        } else {
            anyhow!("读不了技能场景的起始终局快照 {path_str}：{error}")
        }
    })?;
    let parsed = serde_json::from_str::<Value>(&body)
        .map_err(|error| anyhow!("读不懂终局快照 {path_str} 的 JSON：{error}"))?;
    let Some(root) = parsed.as_object() else {
        return Err(anyhow!("终局快照 {path_str} 不是 JSON 对象"));
    };
    let version_ok = matches!(
        root.get("version"),
        Some(Value::Number(number)) if number.as_f64() == Some(1.0)
    );
    if !version_ok {
        return Err(anyhow!("终局快照 {path_str} 的 version 不是 1"));
    }
    if root.get("game").and_then(Value::as_str) != Some(game) {
        return Err(anyhow!(
            "终局快照 {path_str} 属于 {}，不是 {game}",
            js_string(root.get("game"))
        ));
    }
    let Some(state_value) = root.get("state") else {
        return Err(anyhow!("终局快照 {path_str} 没有 state 对象"));
    };
    let Some(state) = state_value.as_object() else {
        return Err(anyhow!("终局快照 {path_str} 没有 state 对象"));
    };
    if !matches!(state.get("position"), Some(Value::Object(_))) {
        return Err(anyhow!("终局快照 {path_str} 没有 position"));
    }
    for key in [
        "party",
        "items",
        "openedChests",
        "bestiary",
        "flags",
        "triggeredEvents",
        "variables",
        "unlockedJobs",
        "timers",
        "scriptOverrides",
        "debug",
    ] {
        if let Some(entry) = state.get(key)
            && !entry.is_array()
        {
            return Err(anyhow!("终局快照 {path_str} 的 state.{key} 不是数组"));
        }
    }
    let init: GameStateInit = serde_json::from_value(Value::Object(state.clone()))
        .map_err(|error| anyhow!("终局快照 {path_str} 用不了：{error}"))?;
    GameState::new(init).map_err(|error| anyhow!("终局快照 {path_str} 用不了：{error}"))
}

/// Borrows opened fake game as a `GameIO` implementation so each recording wrapper can own it.
struct SimIoRef<'a>(&'a SimGameIO);

#[async_trait]
impl GameIO for SimIoRef<'_> {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.0.send(op, fields, wait_ms, cancellation).await
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.0.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.0.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.0.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.0.now()
    }
}

/// Runs one scenario against a fresh fake game, returning its output value.
pub async fn run_skill_scenario(scenario_file: &Path, env: &Env) -> anyhow::Result<Value> {
    let scenario = read_scenario_file(scenario_file).await?;
    let (data, graph) = load_runtime(&scenario.game, scenario.sim.flag_graph, env).await?;
    let script_edges = match graph.as_ref() {
        Some(graph) => script_map_edges(graph, &data.maps).edges,
        None => Vec::new(),
    };
    let start_state = if scenario.start == "new" {
        None
    } else {
        let path = resolve_start_path(&scenario.start, env);
        let path_str = path.to_string_lossy().into_owned();
        Some(load_snapshot_state(&path, &path_str, &scenario.game).await?)
    };
    let start = match (scenario.map_id, scenario.cell) {
        (Some(map_id), Some(cell)) => Some(SimStartPosition { map_id, cell }),
        _ => None,
    };
    let opened = open_sim_game(OpenSimGameOptions {
        game: scenario.game.clone(),
        data: Arc::clone(&data),
        graph: graph.clone(),
        signal: None,
        state: start_state,
        start,
        encounters: scenario.sim.encounters.map(|value| value as f64),
        milliseconds_per_cell: Some(scenario.sim.milliseconds_per_cell),
        seed: Some(scenario.sim.seed as f64),
        env: Some(env.clone()),
    })
    .await?;
    let context = SkillContext {
        data: data.as_ref(),
        graph: graph.as_ref(),
        script_edges: &script_edges,
        game: &scenario.game,
    };
    let cancel = CancellationToken::new();
    let mut steps: Vec<Value> = Vec::with_capacity(scenario.calls.len());
    for (index, call) in scenario.calls.iter().enumerate() {
        let recording = CallRecordingGameIO::new(SimIoRef(&opened.io));
        let outcome = invoke_skill(&recording, call.skill, &call.args, &context, &cancel).await;
        let calls = recording.calls();
        let mut step = Map::new();
        step.insert("step".to_owned(), json!(index));
        step.insert(
            "skill".to_owned(),
            Value::String(call.skill.as_str().to_owned()),
        );
        match outcome {
            Ok(result) => {
                step.insert("result".to_owned(), result);
            }
            Err(error) => {
                step.insert("error".to_owned(), Value::String(error));
            }
        }
        step.insert("calls".to_owned(), Value::Array(calls));
        steps.push(Value::Object(step));
    }
    let state = serde_json::to_value(opened.state.snapshot())?;
    let mut root = Map::new();
    root.insert("steps".to_owned(), Value::Array(steps));
    root.insert("state".to_owned(), state);
    Ok(Value::Object(root))
}

/// Dumps one skill scenario result in canonical parity JSON.
pub async fn parity_dump_skill_run(scenario_file: &Path, env: &Env) -> anyhow::Result<String> {
    let output = run_skill_scenario(scenario_file, env).await?;
    Ok(ffpr_data::parity::canonical_json(&output))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SUPPORTED_SKILLS, SupportedSkill, parse_grind_options, parse_skill_scenario};

    #[test]
    fn parse_skill_scenario_reports_missing_fields_with_ts_chinese_messages() {
        assert_eq!(
            parse_skill_scenario(&json!([])).err().as_deref(),
            Some("场景 的顶层 要是 JSON 对象")
        );
        assert_eq!(
            parse_skill_scenario(&json!({})).err().as_deref(),
            Some("场景 的 calls 要是数组")
        );
        assert_eq!(
            parse_skill_scenario(&json!({ "calls": [{}] }))
                .err()
                .as_deref(),
            Some("场景 的 calls[0].skill 要是字符串")
        );
        assert_eq!(
            parse_skill_scenario(&json!({ "game": 5, "calls": [] }))
                .err()
                .as_deref(),
            Some("场景 的 game 要是字符串")
        );
        assert_eq!(
            parse_skill_scenario(&json!({ "mapId": 1, "calls": [] }))
                .err()
                .as_deref(),
            Some("场景 的 mapId 和 cell 要一起写")
        );
    }

    #[test]
    fn parse_skill_scenario_rejects_unknown_skills_with_the_supported_list() {
        let error = parse_skill_scenario(&json!({
            "calls": [{ "skill": "teleport", "args": {} }]
        }))
        .err()
        .unwrap_or_default();
        assert_eq!(
            error,
            concat!(
                "场景 的 calls[0] 技能「teleport」不在 skill-run 支持范围：",
                "navigate、travelToMap、travelToCell、detourToCell、walkToTerrain、",
                "ensureEntryTransport、readPosition、interactAt、advanceStory、chooseOption、",
                "readScene、regular、fight、healParty、sleepAtInn、usePoint、restAt、buy、",
                "changeJob、optimizeEquipment、leaveMenu、saveGame、grind"
            )
        );
    }

    #[test]
    fn parse_skill_scenario_reports_bad_cells_with_ts_chinese_messages() {
        assert_eq!(
            parse_skill_scenario(&json!({
                "mapId": 1,
                "cell": [1],
                "calls": []
            }))
            .err()
            .as_deref(),
            Some("场景 的 cell 要是 [x, y] 两个整数")
        );
        assert_eq!(
            parse_skill_scenario(&json!({
                "mapId": 1,
                "cell": [1, 2.5],
                "calls": []
            }))
            .err()
            .as_deref(),
            Some("场景 的 cell[1] 要是整数")
        );
        assert_eq!(
            parse_skill_scenario(&json!({
                "mapId": 1,
                "cell": ["x", 2],
                "calls": []
            }))
            .err()
            .as_deref(),
            Some("场景 的 cell[0] 要是有限数值")
        );
        assert_eq!(
            parse_skill_scenario(&json!({
                "cell": [1, 2],
                "calls": []
            }))
            .err()
            .as_deref(),
            Some("场景 的 mapId 和 cell 要一起写")
        );
    }

    #[test]
    fn parse_skill_scenario_applies_sim_defaults_and_overrides() {
        let default =
            parse_skill_scenario(&json!({ "calls": [] })).expect("default scenario should parse");
        assert_eq!(default.game, "ff5");
        assert_eq!(default.start, "new");
        assert_eq!(default.sim.milliseconds_per_cell, 20.0);
        assert_eq!(default.sim.encounters, None);
        assert_eq!(default.sim.seed, 1);
        assert!(default.sim.flag_graph);

        let custom = parse_skill_scenario(&json!({
            "game": "ff1",
            "start": "run/x.json",
            "mapId": 2,
            "cell": [3, 4],
            "sim": {
                "millisecondsPerCell": 5,
                "encounters": 0,
                "seed": 9,
                "flagGraph": false
            },
            "calls": [{ "skill": "readPosition" }]
        }))
        .expect("custom scenario should parse");
        assert_eq!(custom.game, "ff1");
        assert_eq!(custom.start, "run/x.json");
        assert_eq!(custom.map_id, Some(2));
        assert_eq!(custom.cell, Some([3, 4]));
        assert_eq!(custom.sim.milliseconds_per_cell, 5.0);
        assert_eq!(custom.sim.encounters, Some(0));
        assert_eq!(custom.sim.seed, 9);
        assert!(!custom.sim.flag_graph);
        assert_eq!(custom.calls[0].args.len(), 0);
    }

    #[test]
    fn parse_skill_scenario_rejects_invalid_sim_fields_with_ts_messages() {
        assert_eq!(
            parse_skill_scenario(&json!({ "sim": { "encounters": -1 }, "calls": [] }))
                .err()
                .as_deref(),
            Some("场景的 sim.encounters 不能为负数")
        );
        assert_eq!(
            parse_skill_scenario(&json!({ "sim": { "millisecondsPerCell": -1 }, "calls": [] }))
                .err()
                .as_deref(),
            Some("场景的 sim.millisecondsPerCell 不能为负数")
        );
        assert_eq!(
            parse_skill_scenario(&json!({ "sim": { "flagGraph": "yes" }, "calls": [] }))
                .err()
                .as_deref(),
            Some("场景的 sim.flagGraph 要是 true 或 false")
        );
    }

    #[test]
    fn supported_skill_round_trips_every_supported_name() {
        for name in SUPPORTED_SKILLS {
            let parsed = SupportedSkill::parse(name).expect("supported skill should parse");
            assert_eq!(parsed.as_str(), name);
        }
        assert_eq!(SupportedSkill::parse("unknown"), None);
    }

    #[test]
    fn parse_grind_options_maps_targets_and_optional_inn() {
        let parsed = parse_grind_options(
            Some(&json!({
                "mapId": 192,
                "areaId": 81,
                "targets": [
                    { "kind": "battles", "count": 2 },
                    { "kind": "level", "level": 5 },
                    { "kind": "gil", "amount": 500 },
                    { "kind": "bestiary", "monsterIds": [1, 2] },
                    { "kind": "blueMagic", "magicIds": [10] }
                ],
                "maxMinutes": 1.5,
                "maxBattles": 3,
                "inn": { "kind": "inn", "mapId": 100, "cell": [3, 4], "choice": 0 }
            })),
            "grind.args.options",
        )
        .expect("grind options should parse");
        assert_eq!(parsed.map_id, 192);
        assert_eq!(parsed.area_id, Some(81));
        assert_eq!(parsed.targets.len(), 5);
        assert_eq!(parsed.max_minutes, Some(1.5));
        assert_eq!(parsed.max_battles, Some(3));
        assert!(parsed.inn.is_some());
    }
}
