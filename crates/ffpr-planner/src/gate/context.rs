//! Shared state for one submit-gate run: plan/data/graph, the simulated flag state, the per-map
//! region caches, and the Chinese location strings that make every problem point at a segment and
//! station. Pure: no clock, no I/O.
//!
//! Corresponds to `src/planner/gate/context.ts`.

use std::collections::{HashMap, HashSet};

use ffpr_data::{FlagGraph, FlagState, GameData, MapRegion};
use ffpr_runner::plan::{ChapterPlan, PlanStationAction};

use super::types::{GateOptions, GateProblem, GateSeverity};

/// Mutable state shared by every check in one gate run.
pub struct GateContext<'a> {
    pub plan: &'a ChapterPlan,
    pub data: &'a GameData,
    pub graph: Option<&'a FlagGraph>,
    /// Unmodified chapter-start flags; required-story recursion must not use simulated writes.
    pub initial_flags: FlagState,
    /// Simulated flags after all stations already checked, keyed like `FlagState`.
    pub flags: FlagState,
    pub problems: Vec<GateProblem>,
    /// Boss groups already checked at a boss station, so the segment rules table is not rechecked.
    pub boss_stations: HashSet<i64>,
    /// Normal regions include story-event cells, like the executor walks them.
    pub regions: HashMap<i64, Option<MapRegion>>,
    /// Raw collision regions do not open event cells, so a `step` trigger really tests its cell.
    pub wall_regions: HashMap<i64, Option<MapRegion>>,
}

/// Where one problem is reported: segment/station coordinates plus the Chinese `where` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateLocation {
    pub segment: Option<i64>,
    pub station: Option<i64>,
    pub section: Option<String>,
    pub action: Option<PlanStationAction>,
    pub where_: String,
}

/// Creates a fresh gate context from the plan, data, graph, and initial flags.
pub fn create_context<'a>(
    plan: &'a ChapterPlan,
    data: &'a GameData,
    options: GateOptions<'a>,
) -> GateContext<'a> {
    let mut flags = FlagState::new();
    if let Some(initial) = options.initial_flags {
        for (key, value) in initial {
            flags.insert(key.clone(), *value);
        }
    }
    let initial_flags = flags.clone();
    GateContext {
        plan,
        data,
        graph: options.flag_graph,
        initial_flags,
        flags,
        problems: Vec::new(),
        boss_stations: HashSet::new(),
        regions: HashMap::new(),
        wall_regions: HashMap::new(),
    }
}

/// Location for a segment-level problem (no station).
pub fn segment_location(plan: &ChapterPlan, segment_index: usize, detail: &str) -> GateLocation {
    let section = plan
        .segments
        .get(segment_index)
        .map(|segment| segment.section.clone());
    let suffix = match &section {
        Some(section) => format!(" {section}"),
        None => String::new(),
    };
    GateLocation {
        segment: Some(segment_index as i64),
        station: None,
        section,
        action: None,
        where_: format!("第 {} 段{suffix}（{detail}）", segment_index + 1),
    }
}

/// Location for one station-level problem.
pub fn station_location(
    plan: &ChapterPlan,
    segment_index: usize,
    station_index: usize,
    detail: &str,
) -> GateLocation {
    let segment = plan.segments.get(segment_index);
    let station = segment.and_then(|segment| segment.stations.get(station_index));
    let section = segment.map(|segment| segment.section.clone());
    let segment_suffix = match segment {
        Some(segment) => format!(" {}", segment.section),
        None => String::new(),
    };
    GateLocation {
        segment: Some(segment_index as i64),
        station: Some(station_index as i64),
        section,
        action: station.map(|station| station.do_action),
        where_: format!(
            "第 {} 段{segment_suffix} 第 {} 站（{detail}）",
            segment_index + 1,
            station_index + 1
        ),
    }
}

/// Location for a chapter-level problem.
pub fn chapter_location(detail: &str) -> GateLocation {
    GateLocation {
        segment: None,
        station: None,
        section: None,
        action: None,
        where_: format!("章节（{detail}）"),
    }
}

/// Appends one problem to the context.
pub fn push_problem(
    context: &mut GateContext<'_>,
    severity: GateSeverity,
    location: &GateLocation,
    reason: String,
    candidates: Vec<String>,
) {
    context.problems.push(GateProblem {
        severity,
        segment: location.segment,
        station: location.station,
        section: location.section.clone(),
        action: location.action,
        where_: location.where_.clone(),
        reason,
        candidates,
    });
}
