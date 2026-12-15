//! Station policy: which plan table a map uses, how many times a required station is retried,
//! and when an optional station is skipped (`docs/game-split.md` §3.5 `evaluateTurnBack`/
//! `healLogged`/`prepareBoss`/`maybeWorldSave`, §4 `runner/policy`, §5 task J and §7 item 5).
//! The chapter-level fallback (growth targets, recovery trips, boss re-tries) is task K; this
//! module only holds the small decisions one station/segment needs.
//!
//! Corresponds to TypeScript `src/runner/station/policy.ts`.

use ffpr_io::{GameIO, create_game_client};
use ffpr_skills::battle::rules::{Strategy, default_catalog, default_table};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::plan::{PlanStation, SegmentPlan};

use super::types::{StationError, StationOutcome, StationPolicy};

pub const DEFAULT_STATION_POLICY: StationPolicy = StationPolicy {
    retries: 2,
    skip_optional: true,
    retry_delay_ms: 500,
    heal_below_pct: 30.0,
};

/// Where the battle table came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleTableSource {
    Plan,
    Default,
}

impl BattleTableSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Default => "default",
        }
    }
}

pub struct BattleTableChoice {
    pub table: Value,
    pub source: BattleTableSource,
}

/// The first plan table matching this map; an empty `maps` row covers the whole segment.
pub fn battle_table_for_map(segment: &SegmentPlan, map_id: Option<i64>) -> Option<&Strategy> {
    let map_id = map_id?;
    for row in &segment.battle {
        if row.maps.is_empty() || row.maps.contains(&map_id) {
            return row.tables.first();
        }
    }
    None
}

/// The boss plan table for an encounter group, if the segment wrote one.
pub fn boss_tables_for_group(segment: &SegmentPlan, group_id: i64) -> &[Strategy] {
    segment
        .bosses
        .iter()
        .find(|boss| boss.target.group_id == group_id)
        .map_or(&[], |boss| boss.tables.as_slice())
}

/// Which map table was chosen, for the battle log; null means the default table.
pub fn battle_table_index_for_map(segment: &SegmentPlan, map_id: Option<i64>) -> Option<i64> {
    let map_id = map_id?;
    segment
        .battle
        .iter()
        .position(|battle| battle.maps.is_empty() || battle.maps.contains(&map_id))
        .map(|row| row as i64 + 1)
}

/// The default rule table is the old fallback, not a second plan: it is built from the party's
/// jobs and learned spells when no map row matched (`docs/game-split.md` §2.3 `planBattleEntry`).
pub async fn default_battle_table(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Value, StationError> {
    let sample = create_game_client(io, cancel).sample().await?;
    let party_values: Vec<Value> = sample
        .party
        .iter()
        .filter_map(|member| serde_json::to_value(member).ok())
        .collect();
    let table = default_table(&party_values, default_catalog());
    let mut map = Map::new();
    for (actor, rules) in table.iter() {
        let rows: Vec<Value> = rules.iter().cloned().map(Value::Object).collect();
        map.insert(actor.to_owned(), Value::Array(rows));
    }
    Ok(Value::Object(map))
}

/// The plan table for a map, else the party-derived default.
pub async fn battle_table_for(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    segment: &SegmentPlan,
    map_id: Option<i64>,
) -> Result<BattleTableChoice, StationError> {
    if let Some(planned) = battle_table_for_map(segment, map_id) {
        let table = serde_json::to_value(planned)
            .map_err(|error| StationError::Message(error.to_string()))?;
        return Ok(BattleTableChoice {
            table,
            source: BattleTableSource::Plan,
        });
    }
    let table = default_battle_table(io, cancel).await?;
    Ok(BattleTableChoice {
        table,
        source: BattleTableSource::Default,
    })
}

/// Whether `runSegment` should try this failure again. Never retries an optional skip.
pub fn should_retry(
    station: &PlanStation,
    result: &StationOutcome,
    attempts: i64,
    policy: &StationPolicy,
) -> bool {
    let StationOutcome::Failed(failed) = result else {
        return false;
    };
    if !failed.retryable {
        return false;
    }
    if station.optional == Some(true) {
        return false;
    }
    attempts <= policy.retries.max(0)
}

/// `C:912`: a failed recovery before a station is a chapter-level problem, not the next
/// station's failure. Recording it as a policy warning keeps it from silently becoming a skip.
/// `C:1589`: a growth target the current story has not unlocked may be retried later, so its
/// failure stays retryable instead of closing the chapter.
pub fn recovery_warning(detail: impl AsRef<str>) -> String {
    format!(
        "站前恢复失败(这是章级问题,不算下一站失败):{}",
        detail.as_ref()
    )
}

/// Small pure lookup used by `runSegment` to report a station's display target.
pub fn station_label(station: &PlanStation) -> String {
    format!("{} {}", station.do_action, station.target.kind())
}
