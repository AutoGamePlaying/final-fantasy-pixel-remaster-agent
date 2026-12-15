//! The station layer's only battle entry (`docs/game-split.md` §2.3 `planFightBoss`/
//! `planFightNormal`, §3.5 `fightNormal/fightScene`, §4 `runner/station` and §7 item 5).
//! Normal walking battles use the plan's map table (default table when no row matches); a boss
//! uses the boss plan's table. The old two implementations are not copied: both call the same
//! `skills/battle/fight` loop, read the result with `judge`, and write one log line. When the
//! context carries a `BattleLog`, every fight also writes one record (boss fights marked boss).
//!
//! Corresponds to TypeScript `src/runner/station/battle.ts`.

use std::sync::Arc;

use ffpr_data::{
    Cell, EncounterGroup, EncounterGroupOrigin, FlagGraph, GameData, boss_group_by_id,
    encounter_group_by_id,
};
use ffpr_io::{BattleUnit as ReplyUnit, GameIO, PartyMember, Sample, create_game_client};
use ffpr_skills::battle::fight::{BattleHooks, FightOptions, fight, judge};
use ffpr_skills::battle::record::{
    BattleResult, BattleStart, BattleTable, BattleUnit as RecordUnit,
};
use ffpr_skills::battle::rules::Strategy;
use ffpr_skills::move_::{
    BattleStepResult, FightHook, NavigateError, NavigateOptions, NavigateResult, navigate,
};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use crate::log::{RunEventInput, RunEventType, format_iso_millis};
use crate::plan::SegmentPlan;

use super::policy::{
    BattleTableSource, battle_table_for, battle_table_for_map, battle_table_index_for_map,
    boss_tables_for_group, default_battle_table,
};
use super::types::{StationContext, StationError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BattleRunKind {
    #[default]
    Normal,
    Boss,
}

impl BattleRunKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Boss => "boss",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleVerdict {
    Ok,
    Hard,
    Lost,
}

impl BattleVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Hard => "hard",
            Self::Lost => "lost",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleTableUse {
    Plan,
    Boss,
    Default,
}

impl BattleTableUse {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Boss => "boss",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleRun {
    pub kind: BattleRunKind,
    pub ok: bool,
    pub won: bool,
    pub verdict: BattleVerdict,
    pub detail: String,
    pub enemies: Vec<String>,
    pub table: BattleTableUse,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FightCurrentOptions {
    pub kind: BattleRunKind,
    pub hooks: Option<BattleHooks>,
    pub group_id: Option<i64>,
    pub boss_tables: Option<Vec<Strategy>>,
    /// When true, do not write the structured run-log line (the caller logs a combined attempt).
    pub quiet: bool,
}

fn enemy_names(rows: Option<&[ReplyUnit]>) -> Vec<String> {
    rows.unwrap_or(&[])
        .iter()
        .filter_map(|row| row.name.clone())
        .collect()
}

fn record_enemies(rows: Option<&[ReplyUnit]>) -> Vec<RecordUnit> {
    rows.unwrap_or(&[])
        .iter()
        .filter_map(|row| {
            let name = row.name.clone()?;
            Some(RecordUnit {
                name,
                id: row.id,
                // TS includes the field as number|null even when the bridge omitted it.
                book: Some(row.book),
                max_hp: row.max_hp.or(row.hp).unwrap_or(0),
                hp: row.hp.unwrap_or(0),
                mp: row.mp,
                status: row.status.clone(),
                boss: row.boss,
            })
        })
        .collect()
}

fn record_party(rows: &[PartyMember]) -> Vec<RecordUnit> {
    rows.iter()
        .filter_map(|row| {
            let name = row.name.clone()?;
            if name.is_empty() {
                return None;
            }
            Some(RecordUnit {
                name,
                id: row.id,
                book: Some(None),
                max_hp: row.max_hp.or(row.hp).unwrap_or(0),
                hp: row.hp.unwrap_or(0),
                mp: row.mp,
                status: row.status.clone(),
                boss: false,
            })
        })
        .collect()
}

/// The record's map name is display text only; it never takes part in matching.
fn place_name(area_text: Option<&str>, location_text: Option<&str>) -> String {
    [area_text.unwrap_or(""), location_text.unwrap_or("")]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn record_table(
    context: &StationContext<'_>,
    map_id: Option<i64>,
    from: BattleTableUse,
) -> BattleTable {
    match from {
        BattleTableUse::Boss => BattleTable::Boss { map_id },
        BattleTableUse::Plan => BattleTable::Map {
            map_id,
            table: battle_table_index_for_map(&context.segment, map_id),
        },
        BattleTableUse::Default => BattleTable::Default { map_id },
    }
}

fn record_result(lost: bool, verdict: BattleVerdict, error: Option<&str>) -> BattleResult {
    if lost {
        return BattleResult::Wipe;
    }
    if error == Some("timeout") {
        return BattleResult::Timeout;
    }
    if verdict == BattleVerdict::Hard {
        BattleResult::Hard
    } else {
        BattleResult::Ok
    }
}

async fn table_for_battle(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    context: &StationContext<'_>,
    map_id: Option<i64>,
    options: &FightCurrentOptions,
    kind: BattleRunKind,
) -> Result<(Value, BattleTableUse), StationError> {
    if kind == BattleRunKind::Boss {
        let planned: Vec<Strategy> = match &options.boss_tables {
            Some(tables) if !tables.is_empty() => tables.clone(),
            _ => match options.group_id {
                Some(group_id) => boss_tables_for_group(&context.segment, group_id).to_vec(),
                None => Vec::new(),
            },
        };
        if let Some(first) = planned.first() {
            let value = serde_json::to_value(first)
                .map_err(|error| StationError::Message(error.to_string()))?;
            return Ok((value, BattleTableUse::Boss));
        }
    }
    if let Some(hooked) = options
        .hooks
        .as_ref()
        .and_then(|hooks| hooks.table_for.as_ref())
        .and_then(|table_for| table_for(map_id))
        && !hooked.is_null()
    {
        return Ok((hooked, BattleTableUse::Plan));
    }
    if let Some(planned) = battle_table_for_map(&context.segment, map_id) {
        let value = serde_json::to_value(planned)
            .map_err(|error| StationError::Message(error.to_string()))?;
        return Ok((value, BattleTableUse::Plan));
    }
    let planned_default = battle_table_for(io, cancel, &context.segment, map_id).await?;
    let from = match planned_default.source {
        BattleTableSource::Plan => BattleTableUse::Plan,
        BattleTableSource::Default => BattleTableUse::Default,
    };
    Ok((planned_default.table, from))
}

/**
 * The game's own boss marks, in order: the running battle's group is `EncountBoss`; a story
 * `Encount` formation is ordinary even when its monster row carries a Boss bit (group 439/569
 * "哥布林" in the prologue); otherwise the bridge's monster `Boss` bit decides, which also covers
 * random encounters. The plan's group hint is only used when the sample has no group id.
 */
/// Whether any readable enemy on screen is one of the group's monsters; unreadable means yes.
fn enemies_match_group(group: &EncounterGroup, sample: &Sample) -> bool {
    let on_screen = enemy_names(
        sample
            .battle
            .as_ref()
            .and_then(|battle| battle.enemies.as_deref()),
    );
    let expected: Vec<String> = group
        .monster_names
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|name| name.clone())
        .collect();
    if on_screen.is_empty() || expected.is_empty() {
        return true;
    }
    on_screen
        .iter()
        .any(|name| expected.iter().any(|expected| expected == name))
}

pub fn battle_is_boss(
    data: &GameData,
    graph: Option<&FlagGraph>,
    options: &FightCurrentOptions,
    sample: &Sample,
) -> bool {
    let sample_group_id = sample.battle.as_ref().and_then(|battle| battle.group_id);
    let group_id = sample_group_id.or(options.group_id);
    let event_id = sample
        .battle
        .as_ref()
        .and_then(|battle| battle.event_id.clone());
    if let Some(group_id) = group_id {
        if let Some(boss_group) = boss_group_by_id(data, group_id, graph).value {
            // 12-14 live: next to the Wind Shrine 3F trigger a random 黑哥布林/白蛇 fight took the
            // station's group hint (440) because the bridge sent no group, so the boss station
            // reported 巨翼猛禽 beaten and chapter 1 segment 11 found the stairs still closed. A
            // hinted group must also match the enemies on screen when both name lists are readable.
            if sample_group_id.is_none() && !enemies_match_group(&boss_group, sample) {
                return false;
            }
            // The fake game marks a random encounter with an explicit null; it is not the story
            // boss. The live bridge does not send eventId yet, so there the group alone decides.
            return event_id != Some(None);
        }
        if let Some(group) = encounter_group_by_id(data, group_id, graph).value
            && group
                .origins
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|origin| matches!(origin, EncounterGroupOrigin::Event { .. }))
        {
            return false;
        }
    }
    sample.battle.as_ref().and_then(|battle| battle.boss) == Some(true)
}

/// Fight the battle on screen once. A wipe is not automatically a game over (11-03); the caller
/// gets `verdict:"lost"` and the chapter/fallback layer decides whether to load, recover or stop.
pub async fn fight_current(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    context: &StationContext<'_>,
    options: FightCurrentOptions,
) -> Result<BattleRun, StationError> {
    let sample = create_game_client(io, cancel).sample().await?;
    let map_id = sample.user.as_ref().and_then(|user| user.map_id);
    let enemies_before = enemy_names(
        sample
            .battle
            .as_ref()
            .and_then(|battle| battle.enemies.as_deref()),
    );
    // The station's `kind` is only an intent. The record and the table follow the game data, so a
    // planned boss met during an approach is still a boss and a scripted ordinary fight is not.
    let kind = if battle_is_boss(context.data, context.graph, &options, &sample) {
        BattleRunKind::Boss
    } else {
        BattleRunKind::Normal
    };
    let (table, from) = table_for_battle(io, cancel, context, map_id, &options, kind).await?;
    let started = io.now();
    let started_at = format_iso_millis(OffsetDateTime::now_utc());
    let map_name = place_name(
        sample
            .user
            .as_ref()
            .and_then(|user| user.area_text.as_deref()),
        sample
            .user
            .as_ref()
            .and_then(|user| user.location_text.as_deref()),
    );
    let session = context.battles.map(|battles| {
        battles.start(BattleStart {
            map_id,
            map_name,
            boss: kind == BattleRunKind::Boss,
            enemies: record_enemies(
                sample
                    .battle
                    .as_ref()
                    .and_then(|battle| battle.enemies.as_deref()),
            ),
            party: record_party(&sample.party),
            table: record_table(context, map_id, from),
            started_at: Some(started_at),
            started_ms: Some(started as i64),
        })
    });
    let say_source = context.say.clone();
    let mut say_adapter = move |line: String| {
        if let Some(say) = &say_source {
            say(&line);
        }
    };
    let result = fight(
        io,
        &table,
        Some(300.0),
        Some(&mut say_adapter),
        None,
        FightOptions::default(),
        cancel,
    )
    .await?;
    let (verdict, judge_detail) = judge(io, cancel).await?;
    let enemies = enemy_names(Some(&result.enemies));
    let names = if enemies.is_empty() {
        enemies_before
    } else {
        enemies
    };
    let lost = result.error.as_deref() == Some("wiped") || verdict == "lost";
    let won = !lost && result.ok;
    let enemy_text = if names.is_empty() {
        "读不到".to_owned()
    } else {
        names.join("、")
    };
    let error_text = result.error.clone().unwrap_or_else(|| judge_detail.clone());
    let detail = if lost {
        format!("战斗失败(敌人:{enemy_text};{error_text})")
    } else if result.ok {
        format!("战斗胜利(敌人:{enemy_text};{judge_detail})")
    } else {
        format!("战斗没打完(敌人:{enemy_text};{error_text})")
    };
    let run_verdict = if lost {
        BattleVerdict::Lost
    } else if verdict == "hard" {
        BattleVerdict::Hard
    } else {
        BattleVerdict::Ok
    };
    if let Some(session) = &session {
        let outcome = record_result(lost, run_verdict, result.error.as_deref());
        session
            .finish(io.now(), outcome, detail.clone(), &[])
            .await?;
    }
    if !options.quiet {
        let mut event = RunEventInput::new(RunEventType::Battle);
        event.kind = Some(kind.as_str().to_owned());
        event.enemies = Some(names.clone());
        event.won = Some(won);
        event.ms = Some(Some((io.now() - started).max(0.0)));
        event.note = Some(detail.clone());
        event.map = Some(map_id);
        context.log.record(event);
    }
    Ok(BattleRun {
        kind,
        ok: result.ok && !lost,
        won,
        verdict: run_verdict,
        detail,
        enemies: names,
        table: from,
        error: result.error,
    })
}

/// The narrow callback `skills/move.navigate` uses for a battle met while walking.
pub fn battle_step<'a>(
    context: &'a StationContext<'a>,
    cancel: &'a CancellationToken,
    options: FightCurrentOptions,
) -> FightHook<'a> {
    let context_ref = context;
    let cancel_ref = cancel;
    FightHook::new(move || {
        let options = options.clone();
        Box::pin(async move {
            let result = fight_current(context_ref.io, cancel_ref, context_ref, options)
                .await
                .map_err(|error| NavigateError::Failed(error.to_string()))?;
            Ok(BattleStepResult {
                ok: result.ok,
                detail: result.detail,
            })
        })
    })
}

/// A walking seam for `skills/travel` that keeps using the plan's table on each battle.
pub async fn walk_with_battles<'a>(
    context: &'a StationContext<'a>,
    cancel: &'a CancellationToken,
    options: FightCurrentOptions,
    io: &'a dyn GameIO,
    goal: Cell,
    mut move_options: NavigateOptions<'a>,
) -> Result<NavigateResult, NavigateError> {
    let fight_step = battle_step(context, cancel, options);
    move_options.fight = Some(fight_step);
    navigate(io, cancel, goal, move_options).await
}

/// The hooks `navigate`/`regular` expect; the station supplies the actual fight seam too.
pub fn battle_hooks_for(segment: &SegmentPlan) -> BattleHooks {
    let tables_segment = segment.clone();
    let index_segment = segment.clone();
    BattleHooks {
        table_for: Some(Arc::new(move |map_id| {
            battle_table_for_map(&tables_segment, map_id)
                .and_then(|table| serde_json::to_value(table).ok())
        })),
        table_index_for: Some(Arc::new(move |map_id| {
            battle_table_index_for_map(&index_segment, map_id)
        })),
        ..Default::default()
    }
}

/// The default table, exported so a caller can inspect it when no plan row matches.
pub async fn default_table_for(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Value, StationError> {
    default_battle_table(io, cancel).await
}
