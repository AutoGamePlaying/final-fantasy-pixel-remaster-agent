//! Construction of the station context (`docs/game-split.md` §4 `runner`, §5 task J). The host
//! injects `GameIO`, loaded data and the run log; there is deliberately no model interface here,
//! because a chapter executes without another model call (`docs/migration-plan.md` §2 item 3).
//!
//! Corresponds to TypeScript `src/runner/station/context.ts`.

use std::sync::{Arc, Mutex};

use ffpr_data::{FlagGraph, GameData};
use ffpr_io::GameIO;
use ffpr_skills::battle::record::BattleLog;
use ffpr_skills::move_::{MoveSession, create_move_session};

use crate::log::RunLogSink;
use crate::plan::SegmentPlan;

use super::observe::FailureStateCapture;
use super::policy::DEFAULT_STATION_POLICY;
use super::types::{RunnerContext, SayFn, StationContext, StationPolicy};

pub struct RunnerContextInput<'a> {
    pub io: &'a dyn GameIO,
    pub data: &'a GameData,
    pub log: &'a dyn RunLogSink,
    pub policy: Option<StationPolicy>,
    pub session: Option<MoveSession>,
    pub graph: Option<&'a FlagGraph>,
    pub battles: Option<&'a BattleLog>,
    pub chapter: Option<i64>,
    pub say: Option<SayFn>,
    /// Live-only failure-state capture configuration (`None` in sim mode).
    pub failure_state: Option<FailureStateCapture>,
}

impl<'a> RunnerContextInput<'a> {
    /// Creates an input with only the required fields set.
    pub fn new(io: &'a dyn GameIO, data: &'a GameData, log: &'a dyn RunLogSink) -> Self {
        Self {
            io,
            data,
            log,
            policy: None,
            session: None,
            graph: None,
            battles: None,
            chapter: None,
            say: None,
            failure_state: None,
        }
    }
}

/// One context per chapter/run; `run_segment` adds the segment but never rebuilds the session.
pub fn create_runner_context<'a>(input: RunnerContextInput<'a>) -> RunnerContext<'a> {
    RunnerContext {
        io: input.io,
        data: input.data,
        log: input.log,
        policy: input
            .policy
            .unwrap_or_else(|| DEFAULT_STATION_POLICY.clone()),
        session: Arc::new(Mutex::new(
            input.session.unwrap_or_else(create_move_session),
        )),
        graph: input.graph,
        battles: input.battles,
        chapter: input.chapter,
        say: input.say,
        failure_state: input.failure_state,
    }
}

pub fn with_segment<'a>(context: &RunnerContext<'a>, segment: SegmentPlan) -> StationContext<'a> {
    StationContext {
        runner: context.clone(),
        segment,
    }
}
