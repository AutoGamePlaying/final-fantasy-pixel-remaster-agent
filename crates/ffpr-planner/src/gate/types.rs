//! Submit-gate result types (`docs/migration-plan.md` §2 principles 2–4 and §4 chapter plan).
//! The gate answers only what the game data can decide: a missing or ambiguous reference, an
//! object that cannot be reached, a story flag that cannot be set, a shop without the item, a
//! script without the option, or a skipped one-time reward. `退回` (reject) rejects the submission;
//! `警告` (warning) is either a real concern or `无法确认` (unverifiable) when export is incomplete.
//!
//! Corresponds to `src/planner/gate/types.ts`.

use std::fmt;

use ffpr_data::{FlagGraph, FlagState};
use ffpr_runner::plan::PlanStationAction;
use serde::{Deserialize, Serialize};

/// Whether a gate problem blocks a submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GateSeverity {
    #[serde(rename = "退回")]
    Reject,
    #[serde(rename = "警告")]
    Warning,
}

impl GateSeverity {
    /// Wire string exactly as TypeScript writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "退回",
            Self::Warning => "警告",
        }
    }
}

impl fmt::Display for GateSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One problem found by the submit gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateProblem {
    pub severity: GateSeverity,
    /// Zero-based segment index, or `None` (`null`) for a chapter-level problem.
    pub segment: Option<i64>,
    /// Zero-based station index, or `None` (`null`) for segment/chapter-level problems.
    pub station: Option<i64>,
    pub section: Option<String>,
    pub action: Option<PlanStationAction>,
    /// Chinese location, e.g. `第 1 段 Tule 第 3 站（open 宝箱 地图 501 旗标 11）`.
    #[serde(rename = "where")]
    pub where_: String,
    pub reason: String,
    /// Concrete alternatives, for example the cells of the real boss battle event.
    pub candidates: Vec<String>,
}

/// Result of one submit-gate run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateResult {
    /// A submission is acceptable only when no problem has severity `退回` (reject).
    pub ok: bool,
    pub problems: Vec<GateProblem>,
    pub blocking: usize,
    pub warnings: usize,
}

/// Optional inputs for the data-backed gate.
#[derive(Debug, Clone, Default)]
pub struct GateOptions<'a> {
    /// The event flag graph, from `data/script`'s `load_flag_graph` or a fixture. Without it
    /// story, boss-binding and choice checks can only report `无法确认` (unverifiable) warnings.
    pub flag_graph: Option<&'a FlagGraph>,
    /// Flags the chapter starts with. Empty means a fresh game.
    pub initial_flags: Option<&'a FlagState>,
}
