//! Puppet bindings and their movement programs.
//!
//! Corresponds to `src/data/script/puppets.ts` (`docs/migration-plan.md` §9). FF5 cutscenes bind
//! one entity (often the party, entity `-1001`) to a `type 2` subroutine with `SetPuppet`, start
//! the subroutines with `ExecPuppet`, and move the puppets with `Move`/`MoveTo`/`SetPos`/`Lerp`.
//! Every form whose operand meaning is not confirmed is marked unknown instead of guessing.
//!
//! Operand evidence:
//! - `SetPuppet` is `[track, entity, entry]` (`kTrackID`, `kEntityID`, `kAddress`).
//! - `Move` is `[direction, cells, speed]` with directions North/East/South/West = `0..3`.
//! - `MoveTo` is `[axis, target, value, layer, speed]`: axis `0` = X, `1` = Y; target `0` = direct
//!   coordinate, `1` = another entity, `2` = screen edge.
//! - `SetPos` is `[x, y, layer, target, entity]`: target `0` = direct cell, `1` = entity + offset.
//! - `Lerp` is `[x, y, layer]` with duration in `rValues[0]`.
//! - `LookAt` is a direction `0..3`; `Orient` names an entity to face.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::ir::{Script, ScriptInstruction, integer_operand, real_operand, serialize_js_f64};
use super::mnemonics::{MnemonicCategory, classify_mnemonic};

/// Cardinal directions in the operand order (`0..3`) used by `Move` and `LookAt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PuppetDirection {
    Up,
    Right,
    Down,
    Left,
}

/// The four directions in the instruction operand order used by `Move`/`LookAt`.
pub const PUPPET_DIRECTIONS: [PuppetDirection; 4] = [
    PuppetDirection::Up,
    PuppetDirection::Right,
    PuppetDirection::Down,
    PuppetDirection::Left,
];

/// Entity `-1001` is the party leader in every FF5 script.
pub const PLAYER_PUPPET_ENTITY: i64 = -1001;

/// Entity controlled by a `SetPuppet` binding or targeted by `Orient`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PuppetEntity {
    Player,
    #[serde(rename_all = "camelCase")]
    Entity {
        entity_id: i64,
    },
    Unknown {
        reason: String,
    },
}

/// Movement axis used by `MoveTo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PuppetAxis {
    X,
    Y,
}

/// Target specification for a one-axis `MoveTo` instruction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PuppetMoveToTarget {
    Direct {
        value: i64,
    },
    #[serde(rename_all = "camelCase")]
    Entity {
        entity_id: i64,
    },
    Unknown {
        reason: String,
    },
}

/// Target cell or entity-relative offset for a `SetPos` instruction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PuppetPositionTarget {
    Cell {
        cell: [i64; 2],
    },
    #[serde(rename_all = "camelCase")]
    Entity {
        entity_id: i64,
        offset: [i64; 2],
    },
    Unknown {
        reason: String,
    },
}

/// One parsed movement, facing, or visibility operation inside a puppet subroutine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PuppetMove {
    #[serde(rename_all = "camelCase")]
    Move {
        instruction_index: usize,
        direction: PuppetDirection,
        cells: i64,
        speed: i64,
    },
    #[serde(rename_all = "camelCase")]
    MoveTo {
        instruction_index: usize,
        axis: PuppetAxis,
        target: PuppetMoveToTarget,
        layer: i64,
        speed: i64,
    },
    #[serde(rename_all = "camelCase")]
    SetPos {
        instruction_index: usize,
        position: PuppetPositionTarget,
        layer: i64,
    },
    #[serde(rename_all = "camelCase")]
    Lerp {
        instruction_index: usize,
        cell: [i64; 2],
        layer: i64,
        #[serde(serialize_with = "serialize_js_f64")]
        duration: f64,
    },
    #[serde(rename_all = "camelCase")]
    Route {
        instruction_index: usize,
        cell: [i64; 2],
        layer: i64,
        speed: i64,
    },
    #[serde(rename_all = "camelCase")]
    LookAt {
        instruction_index: usize,
        direction: PuppetDirection,
    },
    #[serde(rename_all = "camelCase")]
    Orient {
        instruction_index: usize,
        target: PuppetEntity,
    },
    #[serde(rename_all = "camelCase")]
    Visibility {
        instruction_index: usize,
        visible: bool,
    },
    #[serde(rename_all = "camelCase")]
    Unknown {
        instruction_index: usize,
        mnemonic: String,
        reason: String,
    },
}

/// Linearized movement program extracted from one `SetPuppet` entry point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PuppetProgram {
    pub entry_point: i64,
    pub moves: Vec<PuppetMove>,
    /// Non-null when the subroutine contains control flow or an instruction the reader cannot follow.
    pub issue: Option<String>,
}

/// Classifies an operand entity ID into player, concrete entity, or unknown.
pub fn puppet_entity_of(entity_id: Option<i64>) -> PuppetEntity {
    match entity_id {
        None => PuppetEntity::Unknown {
            reason: "缺少实体编号".to_owned(),
        },
        Some(PLAYER_PUPPET_ENTITY) => PuppetEntity::Player,
        Some(entity_id) => PuppetEntity::Entity { entity_id },
    }
}

/// Maps operand direction `0..=3` to [`PuppetDirection`].
pub fn puppet_direction_of(value: Option<i64>) -> Option<PuppetDirection> {
    let index = usize::try_from(value?).ok()?;
    PUPPET_DIRECTIONS.get(index).copied()
}

/// Follows one `SetPuppet` entry to its `Exit`, collecting movement instructions.
///
/// Static `Call`/`Jump` edges are followed; branches, nested puppets, battles, and map changes
/// record an `issue` so the simulator never guesses a path the game did not take.
pub fn parse_puppet_program(script: &Script, entry_point: i64) -> PuppetProgram {
    let valid_entry = usize::try_from(entry_point)
        .ok()
        .filter(|&index| index < script.instructions.len());
    let Some(start_index) = valid_entry else {
        return PuppetProgram {
            entry_point,
            moves: Vec::new(),
            issue: Some(format!(
                "子程序入口 {entry_point} 不在 0..{} 内",
                script.instructions.len() as isize - 1
            )),
        };
    };

    let mut moves = Vec::new();
    let mut issue: Option<String> = None;
    let mut fail = |reason: String| {
        if issue.is_none() {
            issue = Some(reason);
        }
    };

    let mut returns: Vec<usize> = Vec::new();
    let mut visited: HashSet<usize> = HashSet::new();
    let mut index: Option<usize> = Some(start_index);

    for _guard in 0..4096 {
        let Some(current) = index else {
            break;
        };
        if visited.contains(&current) {
            fail(format!("木偶程序在指令 {current} 形成环"));
            break;
        }
        visited.insert(current);
        let Some(instruction) = script.instructions.get(current) else {
            fail(format!("木偶程序到达不存在的指令 {current}"));
            break;
        };
        if let Some(puppet_move) = parse_puppet_move(instruction) {
            moves.push(puppet_move);
            index = Some(current + 1);
            continue;
        }
        match instruction.mnemonic.as_str() {
            "Call" => {
                let target = integer_operand(instruction, 0)
                    .and_then(|value| usize::try_from(value).ok())
                    .filter(|&value| value < script.instructions.len());
                if let Some(target_index) = target {
                    returns.push(current + 1);
                    index = Some(target_index);
                } else {
                    fail(format!("第 {current} 条 Call 的目标不在脚本内"));
                    index = None;
                }
            }
            "Jump" => {
                let target = integer_operand(instruction, 0)
                    .and_then(|value| usize::try_from(value).ok())
                    .filter(|&value| value < script.instructions.len());
                if let Some(target_index) = target {
                    index = Some(target_index);
                } else {
                    fail(format!("第 {current} 条 Jump 的目标不在脚本内"));
                    index = None;
                }
            }
            "Return" => {
                index = returns.pop();
            }
            "Exit" => {
                index = None;
            }
            "Branch"
            | "BranchByPlayerDirection"
            | "BranchByEntityActive"
            | "BranchByLeader"
            | "BranchByOriginalAudioType" => {
                fail(format!(
                    "第 {current} 条 {} 让木偶程序依赖运行时分支",
                    instruction.mnemonic
                ));
                index = None;
            }
            "SetPuppet" | "ExecPuppet" | "FinishPuppet" => {
                fail(format!(
                    "第 {current} 条在木偶程序里又出现 {}",
                    instruction.mnemonic
                ));
                index = None;
            }
            "ChangeScript"
            | "ChangeScriptAtOnTrigger"
            | "ChangeMap"
            | "Encount"
            | "EncountBoss"
            | "SysCall"
            | "SetTimer"
            | "FinishTimer"
            | "ResetTimer" => {
                fail(format!(
                    "第 {current} 条 {} 会离开木偶子程序",
                    instruction.mnemonic
                ));
                index = None;
            }
            _ => {
                if classify_mnemonic(&instruction.mnemonic) == MnemonicCategory::Unknown {
                    fail(format!("第 {current} 条未知指令 {}", instruction.mnemonic));
                    index = None;
                } else {
                    // Presentation, visibility and facing are cosmetic for movement replay.
                    index = Some(current + 1);
                }
            }
        }
    }

    if index.is_some() {
        fail("木偶程序超过 4096 条指令".to_owned());
    }
    PuppetProgram {
        entry_point,
        moves,
        issue,
    }
}

fn parse_puppet_move(instruction: &ScriptInstruction) -> Option<PuppetMove> {
    match instruction.mnemonic.as_str() {
        "Move" => {
            let direction = puppet_direction_of(integer_operand(instruction, 0));
            let cells = integer_operand(instruction, 1);
            let (Some(direction), Some(cells)) = (direction, cells.filter(|&count| count > 0))
            else {
                return Some(unknown_move(instruction, "Move 的方向或格数不对"));
            };
            Some(PuppetMove::Move {
                instruction_index: instruction.index,
                direction,
                cells,
                speed: integer_operand(instruction, 2).unwrap_or(0),
            })
        }
        "MoveTo" => {
            let axis = match integer_operand(instruction, 0) {
                Some(0) => Some(PuppetAxis::X),
                Some(1) => Some(PuppetAxis::Y),
                _ => None,
            };
            let target_value = integer_operand(instruction, 1);
            let value = integer_operand(instruction, 2);
            let (Some(axis), Some(target_value), Some(value)) = (axis, target_value, value) else {
                return Some(unknown_move(
                    instruction,
                    "MoveTo 的轴、目标类型或坐标不完整",
                ));
            };
            let target = move_to_target_of(target_value, value);
            if let PuppetMoveToTarget::Unknown { reason } = target {
                return Some(unknown_move(instruction, reason));
            }
            Some(PuppetMove::MoveTo {
                instruction_index: instruction.index,
                axis,
                target,
                layer: integer_operand(instruction, 3).unwrap_or(0),
                speed: integer_operand(instruction, 4).unwrap_or(0),
            })
        }
        "SetPos" => {
            let (Some(x), Some(y)) = (
                integer_operand(instruction, 0),
                integer_operand(instruction, 1),
            ) else {
                return Some(unknown_move(instruction, "SetPos 缺少横纵坐标"));
            };
            let layer = integer_operand(instruction, 2).unwrap_or(0);
            let target = integer_operand(instruction, 3).unwrap_or(0);
            if target == 1 {
                let Some(entity_id) = integer_operand(instruction, 4) else {
                    return Some(unknown_move(instruction, "SetPos 以实体为目标但缺少实体号"));
                };
                return Some(PuppetMove::SetPos {
                    instruction_index: instruction.index,
                    position: PuppetPositionTarget::Entity {
                        entity_id,
                        offset: [x, y],
                    },
                    layer,
                });
            }
            if target != 0 {
                return Some(unknown_move(
                    instruction,
                    format!("SetPos 的目标类型 {target} 未确认"),
                ));
            }
            Some(PuppetMove::SetPos {
                instruction_index: instruction.index,
                position: PuppetPositionTarget::Cell { cell: [x, y] },
                layer,
            })
        }
        "Lerp" => {
            let (Some(x), Some(y)) = (
                integer_operand(instruction, 0),
                integer_operand(instruction, 1),
            ) else {
                return Some(unknown_move(instruction, "Lerp 缺少目标格"));
            };
            Some(PuppetMove::Lerp {
                instruction_index: instruction.index,
                cell: [x, y],
                layer: integer_operand(instruction, 2).unwrap_or(0),
                duration: real_operand(instruction, 0).unwrap_or(0.0),
            })
        }
        "LookAt" => {
            let Some(direction) = puppet_direction_of(integer_operand(instruction, 0)) else {
                return Some(unknown_move(instruction, "LookAt 的朝向不是 0..3"));
            };
            Some(PuppetMove::LookAt {
                instruction_index: instruction.index,
                direction,
            })
        }
        "Show" | "ShowPlayer" => Some(PuppetMove::Visibility {
            instruction_index: instruction.index,
            visible: true,
        }),
        "Hide" | "HidePlayer" => Some(PuppetMove::Visibility {
            instruction_index: instruction.index,
            visible: false,
        }),
        "Orient" => {
            let Some(entity_id) = integer_operand(instruction, 0) else {
                return Some(unknown_move(instruction, "Orient 缺少目标实体"));
            };
            Some(PuppetMove::Orient {
                instruction_index: instruction.index,
                target: puppet_entity_of(Some(entity_id)),
            })
        }
        "Route" => {
            let (Some(x), Some(y)) = (
                integer_operand(instruction, 0),
                integer_operand(instruction, 1),
            ) else {
                return Some(unknown_move(instruction, "Route 缺少目标格"));
            };
            Some(PuppetMove::Route {
                instruction_index: instruction.index,
                cell: [x, y],
                layer: integer_operand(instruction, 2).unwrap_or(0),
                speed: integer_operand(instruction, 3).unwrap_or(0),
            })
        }
        "AssignMoveRoute" => Some(unknown_move(
            instruction,
            "AssignMoveRoute 的路径编号语义未确认",
        )),
        _ => None,
    }
}

fn move_to_target_of(target: i64, value: i64) -> PuppetMoveToTarget {
    match target {
        0 => PuppetMoveToTarget::Direct { value },
        1 => PuppetMoveToTarget::Entity { entity_id: value },
        2 => PuppetMoveToTarget::Unknown {
            reason: "MoveTo 以画面边缘为目标，依赖镜头状态".to_owned(),
        },
        other => PuppetMoveToTarget::Unknown {
            reason: format!("MoveTo 的目标类型 {other} 未确认"),
        },
    }
}

fn unknown_move(instruction: &ScriptInstruction, reason: impl Into<String>) -> PuppetMove {
    PuppetMove::Unknown {
        instruction_index: instruction.index,
        mnemonic: instruction.mnemonic.clone(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        PuppetAxis, PuppetEntity, PuppetMove, PuppetMoveToTarget, PuppetPositionTarget,
        parse_puppet_program,
    };
    use crate::script::effects::{PuppetEffect, ScriptEffectPayload, summarize_script};
    use crate::script::ir::{ScriptOperands, parse_script};
    use crate::script::test_support::fixture_script;

    fn move_kind(puppet_move: &PuppetMove) -> &'static str {
        match puppet_move {
            PuppetMove::Move { .. } => "move",
            PuppetMove::MoveTo { .. } => "move-to",
            PuppetMove::SetPos { .. } => "set-pos",
            PuppetMove::Lerp { .. } => "lerp",
            PuppetMove::Route { .. } => "route",
            PuppetMove::LookAt { .. } => "look-at",
            PuppetMove::Orient { .. } => "orient",
            PuppetMove::Visibility { .. } => "visibility",
            PuppetMove::Unknown { .. } => "unknown",
        }
    }

    #[test]
    fn set_puppet_parses_party_and_npc_bindings_with_subroutine_moves() {
        let summary = summarize_script(&fixture_script("puppets"));
        assert!(summary.complete);

        let bindings: Vec<&PuppetEffect> = summary
            .effects
            .iter()
            .filter_map(|effect| match &effect.payload {
                ScriptEffectPayload::StateChange {
                    puppet: Some(puppet @ PuppetEffect::Bind { .. }),
                    ..
                } => Some(puppet),
                _ => None,
            })
            .collect();
        assert_eq!(bindings.len(), 2);

        let PuppetEffect::Bind {
            entity,
            entry_point,
            program,
            ..
        } = bindings[0]
        else {
            panic!("first binding should be Bind");
        };
        assert_eq!(entity, &PuppetEntity::Player);
        assert_eq!(*entry_point, 5);
        let player_kinds: Vec<&str> = program.moves.iter().map(move_kind).collect();
        assert_eq!(player_kinds, vec!["set-pos", "move", "look-at"]);
        assert!(matches!(
            program.moves.first(),
            Some(PuppetMove::SetPos {
                position: PuppetPositionTarget::Cell { cell: [2, 3] },
                ..
            })
        ));

        let PuppetEffect::Bind {
            entity, program, ..
        } = bindings[1]
        else {
            panic!("second binding should be Bind");
        };
        assert_eq!(entity, &PuppetEntity::Entity { entity_id: 42 });
        let npc_kinds: Vec<&str> = program.moves.iter().map(move_kind).collect();
        assert_eq!(npc_kinds, vec!["move-to", "move-to", "orient"]);
        let axes: Vec<(PuppetAxis, &str)> = program
            .moves
            .iter()
            .filter_map(|puppet_move| match puppet_move {
                PuppetMove::MoveTo { axis, target, .. } => {
                    let target_kind = match target {
                        PuppetMoveToTarget::Direct { .. } => "direct",
                        PuppetMoveToTarget::Entity { .. } => "entity",
                        PuppetMoveToTarget::Unknown { .. } => "unknown",
                    };
                    Some((*axis, target_kind))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            axes,
            vec![(PuppetAxis::X, "direct"), (PuppetAxis::Y, "entity")]
        );
    }

    #[test]
    fn exec_puppet_preserves_async_and_finish_puppet_is_separate_operation() {
        let summary = summarize_script(&fixture_script("puppets"));
        let exec = summary
            .effects
            .iter()
            .find_map(|effect| match &effect.payload {
                ScriptEffectPayload::StateChange {
                    puppet: Some(puppet @ PuppetEffect::Exec { .. }),
                    ..
                } => Some(puppet),
                _ => None,
            });
        assert_eq!(exec, Some(&PuppetEffect::Exec { is_async: false }));

        let finish = summary
            .effects
            .iter()
            .find_map(|effect| match &effect.payload {
                ScriptEffectPayload::StateChange {
                    puppet: Some(puppet @ PuppetEffect::Finish),
                    ..
                } => Some(puppet),
                _ => None,
            });
        assert!(finish.is_some());
    }

    #[test]
    fn route_parses_target_cell_while_assign_move_route_stays_unknown() {
        let mut script = fixture_script("puppets");
        script.instructions[5].mnemonic = "Route".to_owned();
        script.instructions[5].operands = ScriptOperands {
            i_values: vec![4, 5, 0, 2],
            r_values: Vec::new(),
            s_values: Vec::new(),
        };
        let route = parse_puppet_program(&script, 5);
        assert_eq!(route.issue, None);
        assert_eq!(
            route.moves.first(),
            Some(&PuppetMove::Route {
                instruction_index: 5,
                cell: [4, 5],
                layer: 0,
                speed: 2,
            })
        );
    }

    #[test]
    fn branch_and_assign_move_route_in_puppet_subroutine_are_marked_unknown() {
        let branch = parse_script(
            &json!({
                "Name": "sc_spec_puppet_unknown",
                "Segments": [{ "Label": "Puppet_0000", "EntryPoint": 0, "Count": 3 }],
                "Mnemonics": [
                    {
                        "mnemonic": "Branch",
                        "type": 2,
                        "operands": {
                            "iValues": [1, 1, 2],
                            "rValues": [],
                            "sValues": ["ScenarioFlag1", "＝", "imm"]
                        }
                    },
                    {
                        "mnemonic": "AssignMoveRoute",
                        "type": 2,
                        "operands": { "iValues": [4], "rValues": [], "sValues": [] }
                    },
                    {
                        "mnemonic": "Exit",
                        "type": 2,
                        "operands": { "iValues": [], "rValues": [], "sValues": [] }
                    }
                ]
            }),
            None,
        )
        .expect("puppet branch script should parse");
        let program = parse_puppet_program(&branch, 0);
        assert!(
            program.issue.as_deref().unwrap_or("").contains("Branch"),
            "expected Branch issue, got {:?}",
            program.issue
        );
        assert!(program.moves.is_empty());

        let mut script = fixture_script("puppets");
        script.instructions[5].mnemonic = "AssignMoveRoute".to_owned();
        script.instructions[5].operands = ScriptOperands {
            i_values: vec![4],
            r_values: Vec::new(),
            s_values: Vec::new(),
        };
        let route = parse_puppet_program(&script, 5);
        assert_eq!(route.issue, None);
        assert!(matches!(
            route.moves.first(),
            Some(PuppetMove::Unknown { .. })
        ));
    }
}
