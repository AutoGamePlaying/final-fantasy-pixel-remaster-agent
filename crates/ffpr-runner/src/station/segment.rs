//! In-segment station order (`docs/game-split.md` §3.6 `runSegment` retries/optional skips,
//! §4 `runner`, §5 task J and §7 item 1). The chapter tree is chapter → segment → station;
//! this module owns only the segment loop: preparation, station order, bounded retries for a
//! required station, optional-station skips, and returning a structured stop. Chapter fallback,
//! resuming and reports are task K.
//!
//! Corresponds to TypeScript `src/runner/station/segment.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::log::{RunEventInput, RunEventType, RunStationResult};
use crate::plan::{PlanStationAction, SegmentPlan};

use super::context::with_segment;
use super::policy::should_retry;
use super::prepare::prepare_segment;
use super::station::{StationRunOptions, run_station};
use super::types::{
    RunnerContext, SegmentOutcome, StationError, StationOutcome, StationRun, skipped,
};

/// Future returned by the pre-station gate callback.
pub type BeforeStationFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), StationError>> + Send + 'a>>;

/// Pre-station gate awaited before each station starts.
pub type BeforeStationHook =
    Arc<dyn for<'a> Fn(i64, i64, &'a CancellationToken) -> BeforeStationFuture<'a> + Send + Sync>;

/// Options for [`run_segment`].
#[derive(Default)]
pub struct SegmentRunOptions {
    /// Awaited before each station starts (excluding the first when already gated by the chapter).
    pub before_station: Option<BeforeStationHook>,
    /// True when the chapter loop already awaited `before_station` for this segment's first station.
    pub first_station_gated: bool,
}

fn outcome_detail(result: &StationOutcome) -> &str {
    match result {
        StationOutcome::Done(value) => &value.detail,
        StationOutcome::AlreadyDone(value) => &value.detail,
        StationOutcome::Skipped(value) => &value.detail,
        StationOutcome::Failed(value) => &value.detail,
        StationOutcome::NeedsHandling(value) => &value.detail,
    }
}

fn skip_of(result: StationOutcome) -> StationOutcome {
    if matches!(result, StationOutcome::Skipped(_)) {
        return result;
    }
    let (reason, detail) = match &result {
        StationOutcome::Failed(value) => (value.reason, value.detail.clone()),
        _ => (
            super::types::StationFailureReason::StationError,
            outcome_detail(&result).to_owned(),
        ),
    };
    StationOutcome::Skipped(skipped(reason, format!("可选站做不成:{detail}")))
}

fn set_context(event: &mut RunEventInput, context: &RunnerContext<'_>, segment: &SegmentPlan) {
    event.chapter = context.chapter;
    event.segment = Some(segment.index);
    event.section = Some(segment.section.clone());
}

/// Run one segment's stations in plan order. A required station's retryable failure is retried
/// up to the policy's count; an optional failure becomes a skip and the next station runs. A
/// needs-handling result (game over, unanswered option, off-plan) stops the segment without
/// retrying; the chapter layer decides what to do next.
///
/// `C:912`: a station's failure is not silently turned into a recovery skip. The fallback log
/// line and the returned failure keep the reason visible to task K.
pub async fn run_segment(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    options: SegmentRunOptions,
    cancel: &CancellationToken,
) -> Result<SegmentOutcome, StationError> {
    let station_context = with_segment(context, segment.clone());
    let mut start_event = RunEventInput::new(RunEventType::SegmentStart);
    set_context(&mut start_event, context, segment);
    start_event.note = Some(segment.goal.clone());
    context.log.record(start_event);
    let prep = prepare_segment(context, segment, cancel).await?;
    let mut stations: Vec<StationRun> = Vec::new();
    for (position, station) in segment.stations.iter().enumerate() {
        if let Some(before_station) = options.before_station.as_ref() {
            let already_gated = position == 0 && options.first_station_gated;
            if !already_gated {
                let future = before_station(segment.index, station.index, cancel);
                future.await?;
                if cancel.is_cancelled() {
                    return Err(StationError::Message("站前闸门等待期间收到取消".to_owned()));
                }
            }
        }
        let mut attempts = 0_i64;
        let mut result: StationOutcome;
        let next = segment.stations.get(position + 1);
        loop {
            attempts += 1;
            result = run_station(
                &station_context,
                station,
                StationRunOptions {
                    handoff_to: next
                        .filter(|next| next.do_action == PlanStationAction::Choose)
                        .cloned(),
                },
                cancel,
            )
            .await?;
            if !should_retry(station, &result, attempts, &context.policy) {
                break;
            }
            let (reason, detail) = match &result {
                StationOutcome::Failed(value) => (value.reason, value.detail.clone()),
                _ => (
                    super::types::StationFailureReason::StationError,
                    outcome_detail(&result).to_owned(),
                ),
            };
            let mut event = RunEventInput::new(RunEventType::Fallback);
            set_context(&mut event, context, segment);
            event.station = Some(station.index);
            event.kind = Some("retry".to_owned());
            event.attempt = Some(attempts);
            event.reason = Some(reason.as_str().to_owned());
            event.note = Some(detail);
            context.log.record(event);
            if context.policy.retry_delay_ms > 0
                && let Ok(delay) = u64::try_from(context.policy.retry_delay_ms)
            {
                context.io.sleep(delay, cancel).await?;
            }
        }
        if matches!(result, StationOutcome::Failed(_)) && station.optional.unwrap_or(false) {
            result = skip_of(result);
            let (reason, detail) = match &result {
                StationOutcome::Skipped(value) => (value.reason, value.detail.clone()),
                _ => (
                    super::types::StationFailureReason::StationError,
                    outcome_detail(&result).to_owned(),
                ),
            };
            let mut event = RunEventInput::new(RunEventType::Fallback);
            set_context(&mut event, context, segment);
            event.station = Some(station.index);
            event.kind = Some("skip".to_owned());
            event.attempt = Some(attempts);
            event.reason = Some(reason.as_str().to_owned());
            event.note = Some(detail);
            context.log.record(event);
        }
        let run = StationRun {
            station: station.clone(),
            result,
            attempts,
        };
        stations.push(run.clone());
        if let StationOutcome::NeedsHandling(value) = &run.result {
            let mut event = RunEventInput::new(RunEventType::SegmentEnd);
            set_context(&mut event, context, segment);
            event.station = Some(station.index);
            event.status = Some("blocked".to_owned());
            event.result = Some(RunStationResult::Blocked);
            event.note = Some(value.detail.clone());
            context.log.record(event);
            return Ok(SegmentOutcome::NeedsHandling {
                prep,
                stations,
                needs: run,
            });
        }
        if let StationOutcome::Failed(value) = &run.result {
            let mut event = RunEventInput::new(RunEventType::Fallback);
            set_context(&mut event, context, segment);
            event.station = Some(station.index);
            event.kind = Some("stop".to_owned());
            event.attempt = Some(attempts);
            event.reason = Some(value.reason.as_str().to_owned());
            event.note = Some(value.detail.clone());
            context.log.record(event);
            let mut end_event = RunEventInput::new(RunEventType::SegmentEnd);
            set_context(&mut end_event, context, segment);
            end_event.station = Some(station.index);
            end_event.status = Some("failed".to_owned());
            end_event.result = Some(RunStationResult::Failed);
            end_event.note = Some(value.detail.clone());
            context.log.record(end_event);
            return Ok(SegmentOutcome::Failed {
                prep,
                stations,
                failed: run,
            });
        }
    }
    let mut end_event = RunEventInput::new(RunEventType::SegmentEnd);
    set_context(&mut end_event, context, segment);
    end_event.status = Some("done".to_owned());
    end_event.result = Some(RunStationResult::Done);
    end_event.note = Some(format!("完成 {} 站", stations.len()));
    context.log.record(end_event);
    Ok(SegmentOutcome::Done { prep, stations })
}
