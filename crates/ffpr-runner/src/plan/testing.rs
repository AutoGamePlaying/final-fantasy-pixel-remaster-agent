//! Shared test helpers for chapter plan validation and storage tests.
//!
//! Corresponds to `test/runner/plan/helpers.ts`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::types::{
    ChapterPlan, ChapterProgress, ChapterProgressSegment, ChapterProgressStation,
    ChapterProgressStatus, ChapterStationStatus, SegmentPlan,
};
use super::validate::{is_chapter_plan, validate_chapter_plan};

/// Path to `test/fixtures/runner/plan/valid-plan.json` relative to this crate.
pub fn valid_plan_fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test/fixtures/runner/plan/valid-plan.json")
}

/// Parses `test/fixtures/runner/plan/valid-plan.json` into a mutable JSON value.
pub fn valid_plan_value() -> Value {
    let body = fs::read_to_string(valid_plan_fixture_path()).expect("read valid-plan.json fixture");
    let parsed: Value = serde_json::from_str(&body).expect("parse valid-plan.json fixture");
    assert!(parsed.is_object(), "valid-plan.json must be a JSON object");
    parsed
}

/// Loads and validates `test/fixtures/runner/plan/valid-plan.json` as a typed [`ChapterPlan`].
pub fn valid_plan() -> ChapterPlan {
    let parsed = valid_plan_value();
    let validation = validate_chapter_plan(&parsed);
    assert!(validation.ok, "{}", validation.problems.join("\n"));
    assert!(is_chapter_plan(&parsed));
    serde_json::from_value(parsed).expect("deserialize valid-plan.json into ChapterPlan")
}

/// Returns a mutable reference to `plan.segments[index]` as a JSON object.
pub fn segment_of_mut(plan: &mut Value, index: usize) -> &mut Map<String, Value> {
    plan.get_mut("segments")
        .and_then(Value::as_array_mut)
        .and_then(|segments| segments.get_mut(index))
        .and_then(Value::as_object_mut)
        .expect("segment object at index")
}

/// Returns a mutable reference to `plan.segments[segment_index].stations[station_index]`.
pub fn station_of_mut(
    plan: &mut Value,
    station_index: usize,
    segment_index: usize,
) -> &mut Map<String, Value> {
    segment_of_mut(plan, segment_index)
        .get_mut("stations")
        .and_then(Value::as_array_mut)
        .and_then(|stations| stations.get_mut(station_index))
        .and_then(Value::as_object_mut)
        .expect("station object at index")
}

/// Returns a clone of the first segment of `plan`.
pub fn first_segment(plan: &ChapterPlan) -> SegmentPlan {
    plan.segments
        .first()
        .cloned()
        .expect("plan must have a first segment")
}

/// Builds a synthetic running [`ChapterProgress`] matching `progressOf` in `helpers.ts`.
pub fn progress_of(plan: &ChapterPlan) -> ChapterProgress {
    ChapterProgress {
        game: "ff5".to_owned(),
        chapter: plan.chapter,
        goal: plan.goal.clone(),
        revision: 1,
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:01:00.000Z".to_owned(),
        finished_at: None,
        status: ChapterProgressStatus::Running,
        segment: 0,
        segments: plan
            .segments
            .iter()
            .map(|segment| ChapterProgressSegment {
                section: segment.section.clone(),
                stations: segment
                    .stations
                    .iter()
                    .enumerate()
                    .map(|(index, station)| ChapterProgressStation {
                        index: index as i64,
                        target: station.target.clone(),
                        do_action: station.do_action,
                        status: if index == 0 {
                            ChapterStationStatus::Current
                        } else {
                            ChapterStationStatus::Pending
                        },
                        note: if index == 0 {
                            "正在执行测试站".to_owned()
                        } else {
                            String::new()
                        },
                    })
                    .collect(),
            })
            .collect(),
        fallbacks: Vec::new(),
        previous_exception: None,
        blocked_text: None,
    }
}
