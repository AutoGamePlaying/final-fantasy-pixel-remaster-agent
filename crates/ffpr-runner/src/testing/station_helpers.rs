//! Station test helpers (`test/runner/station/helpers.ts`).

use std::sync::{Mutex, PoisonError};

use ffpr_data::{FlagGraph, GameData};
use ffpr_io::GameIO;
use ffpr_skills::battle::record::BattleLog;

use crate::log::{RunEventInput, RunLogSink};
use crate::plan::{
    BossReference, MapReference, NpcReference, PlanEquipMode, PlanPrep, PlanStation,
    PlanStationAction, SegmentPlan, StationTarget,
};
use crate::station::{
    DEFAULT_STATION_POLICY, RunnerContext, StationContext, StationPolicy, create_runner_context,
    with_segment,
};

pub struct MemoryLog {
    events: Mutex<Vec<RunEventInput>>,
}

impl MemoryLog {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    pub fn events(&self) -> Vec<RunEventInput> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn by_type(&self, event_type: crate::log::RunEventType) -> Vec<RunEventInput> {
        self.events()
            .into_iter()
            .filter(|event| event.event_type == event_type)
            .collect()
    }
}

impl Default for MemoryLog {
    fn default() -> Self {
        Self::new()
    }
}

impl RunLogSink for MemoryLog {
    fn record(&self, event: RunEventInput) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub fn empty_prep() -> PlanPrep {
    PlanPrep {
        jobs: Vec::new(),
        equip: PlanEquipMode::Keep,
        buy: Vec::new(),
        rows: Vec::new(),
    }
}

pub fn station(index: i64, do_action: PlanStationAction, target: StationTarget) -> PlanStation {
    PlanStation {
        index,
        target,
        do_action,
        why: None,
        choose: None,
        until: None,
        items: None,
        optional: None,
        book: None,
    }
}

pub fn segment(stations: Vec<PlanStation>) -> SegmentPlan {
    SegmentPlan {
        version: 2,
        index: 0,
        section: "测试段".to_owned(),
        goal: "跑通测试站".to_owned(),
        prep: empty_prep(),
        stations,
        battle: Vec::new(),
        bosses: Vec::new(),
        turn_back: Vec::new(),
        notes: None,
        dropped: None,
    }
}

pub fn map_target(map_id: i64) -> StationTarget {
    StationTarget::Map(MapReference { map_id, name: None })
}

pub fn npc_target(map_id: i64, file: &str, entity_id: i64) -> StationTarget {
    StationTarget::Npc(NpcReference {
        map_id,
        file: file.to_owned(),
        entity_id,
        name: None,
    })
}

pub fn boss_target(group_id: i64) -> StationTarget {
    StationTarget::Boss(BossReference {
        group_id,
        name: None,
    })
}

#[derive(Default)]
pub struct ContextOptions<'a> {
    pub policy: Option<StationPolicy>,
    pub chapter: Option<i64>,
    pub graph: Option<&'a FlagGraph>,
    pub battles: Option<&'a BattleLog>,
}

pub fn runner_context<'a>(
    io: &'a dyn GameIO,
    data: &'a GameData,
    log: &'a MemoryLog,
    options: ContextOptions<'a>,
) -> RunnerContext<'a> {
    let mut input = crate::station::RunnerContextInput::new(io, data, log);
    input.policy = Some(
        options
            .policy
            .unwrap_or_else(|| DEFAULT_STATION_POLICY.clone()),
    );
    input.chapter = options.chapter;
    input.graph = options.graph;
    input.battles = options.battles;
    create_runner_context(input)
}

pub fn station_context<'a>(
    io: &'a dyn GameIO,
    data: &'a GameData,
    log: &'a MemoryLog,
    segment_plan: SegmentPlan,
    options: ContextOptions<'a>,
) -> StationContext<'a> {
    with_segment(&runner_context(io, data, log, options), segment_plan)
}
