//! Chapter ownership gate shared by the planning service and AGP module (`docs/rust-plan.md` §2).
//!
//! Corresponds to TypeScript `src/host/dsh/gate.ts`: after a plan passes the submit gate the model
//! leaves — a runner progress file that says `running`/`blocked`, or a saved plan with no matching
//! run yet (`waiting`), refuses every tool except `chapter_status`.
//!
//! 11-11: the plan's presence without a matching progress record is the durable "等待执行" state.
//! It deliberately has no extra state file; the executor's first progress write supersedes it, and
//! a stale waiting file could otherwise outlive the run it described.

use std::sync::{Arc, Mutex, PoisonError};

use ffpr_runner::{ChapterPlan, ChapterProgress, ChapterProgressStatus};

/// The two execution states that keep the model out; `Waiting` is added by the planning gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChapterOwnerPhase {
    Waiting,
    Running,
    Blocked,
}

/// Active chapter owner preventing concurrent model planning calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChapterOwner {
    pub chapter: i64,
    pub phase: ChapterOwnerPhase,
}

/// The one Chinese answer for a model tool call while the executor owns the chapter.
pub fn chapter_busy_text(owner: ChapterOwner) -> String {
    let state = match owner.phase {
        ChapterOwnerPhase::Waiting => {
            format!("第 {} 章的计划已经提交，正在等执行器接手", owner.chapter)
        }
        ChapterOwnerPhase::Running => format!("第 {} 章正由执行器在后台跑", owner.chapter),
        ChapterOwnerPhase::Blocked => format!("第 {} 章正在等待开发修复", owner.chapter),
    };
    format!("{state}，这一轮到此结束，不要再调用工具；整章跑完会再叫你")
}

/// Transport-agnostic chapter ownership check shared by the planning service and AGP module.
/// Everything is refused except the read-only `chapter_status`, matching the old task 160 guard;
/// the returned string is the one Chinese sentence the model sees.
pub fn check_chapter_tool_guard(tool_name: &str, owner: Option<ChapterOwner>) -> Option<String> {
    if tool_name == "chapter_status" {
        return None;
    }
    owner.map(chapter_busy_text)
}

/// Decide the owner from the two durable facts. A `running`/`blocked` run always owns its chapter;
/// a saved plan owns it as `waiting` until that chapter has a progress record of its own. A
/// finished run releases the model, and a saved plan for the next chapter waits again.
pub fn owner_of(
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
) -> Option<ChapterOwner> {
    if let Some(progress) = progress {
        match progress.status {
            ChapterProgressStatus::Running => {
                return Some(ChapterOwner {
                    chapter: progress.chapter,
                    phase: ChapterOwnerPhase::Running,
                });
            }
            ChapterProgressStatus::Blocked => {
                return Some(ChapterOwner {
                    chapter: progress.chapter,
                    phase: ChapterOwnerPhase::Blocked,
                });
            }
            ChapterProgressStatus::Done
            | ChapterProgressStatus::Exception
            | ChapterProgressStatus::Aborted => {}
        }
    }
    let plan = plan?;
    if progress.is_none_or(|record| plan.chapter > record.chapter) {
        return Some(ChapterOwner {
            chapter: plan.chapter,
            phase: ChapterOwnerPhase::Waiting,
        });
    }
    None
}

/// Small thread-safe mutable holder shared by the planning service and tool guards. `adopt` is
/// called from async refresh points; `current` is read synchronously by guards.
#[derive(Debug, Clone, Default)]
pub struct ChapterGate {
    owner: Arc<Mutex<Option<ChapterOwner>>>,
}

impl ChapterGate {
    /// Creates an empty gate with no chapter owner.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current chapter owner, if any.
    pub fn current(&self) -> Option<ChapterOwner> {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adopts the durable on-disk owner while avoiding a downgrade from in-memory `running` back
    /// to `waiting` before the executor writes its first progress row.
    pub fn adopt(
        &self,
        plan: Option<&ChapterPlan>,
        progress: Option<&ChapterProgress>,
    ) -> Option<ChapterOwner> {
        let next = owner_of(plan, progress);
        let mut guard = self.owner.lock().unwrap_or_else(PoisonError::into_inner);
        // A background launch sets "running" before the executor writes its first progress row.
        // Reading the files in that short window must not downgrade the in-memory owner back to
        // "waiting"; a fresh process has no owner and still adopts the durable waiting state.
        if let (Some(next_owner), Some(current_owner)) = (next, *guard)
            && next_owner.phase == ChapterOwnerPhase::Waiting
            && current_owner.phase == ChapterOwnerPhase::Running
            && current_owner.chapter == next_owner.chapter
        {
            return Some(current_owner);
        }
        *guard = next;
        next
    }

    /// A passed submission is immediately `waiting` for this chapter.
    pub fn submitted(&self, plan: &ChapterPlan) {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = Some(ChapterOwner {
            chapter: plan.chapter,
            phase: ChapterOwnerPhase::Waiting,
        });
    }

    /// Marks the chapter as `running` before the first progress write lands.
    pub fn executing(&self, chapter: i64) {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = Some(ChapterOwner {
            chapter,
            phase: ChapterOwnerPhase::Running,
        });
    }

    /// Clears ownership (tests and operator reset).
    pub fn clear(&self) {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use ffpr_runner::{
        ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterProgress,
        ChapterProgressSegment, ChapterProgressStation, ChapterProgressStatus,
        ChapterStationStatus, MapReference, PlanEquipMode, PlanPrep, PlanStation,
        PlanStationAction, SegmentPlan, StationTarget,
    };

    use super::{
        ChapterGate, ChapterOwner, ChapterOwnerPhase, chapter_busy_text, check_chapter_tool_guard,
        owner_of,
    };

    fn plan(chapter: i64) -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter,
            goal: format!("第 {chapter} 章"),
            end_event: None,
            segments: vec![SegmentPlan {
                version: 2,
                index: 0,
                section: "测试".to_owned(),
                goal: "测试".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![PlanStation {
                    index: 0,
                    target: StationTarget::Map(MapReference {
                        map_id: 501,
                        name: None,
                    }),
                    do_action: PlanStationAction::Move,
                    why: None,
                    choose: None,
                    until: None,
                    items: None,
                    optional: None,
                    book: None,
                }],
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            }],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 0,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: None,
                    tries: 0,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }

    fn progress(chapter: i64, status: ChapterProgressStatus) -> ChapterProgress {
        ChapterProgress {
            game: "ff5".to_owned(),
            chapter,
            goal: "测试".to_owned(),
            revision: 1,
            started_at: "2026-11-23T00:00:00.000Z".to_owned(),
            updated_at: "2026-11-23T00:00:00.000Z".to_owned(),
            finished_at: (status == ChapterProgressStatus::Done)
                .then(|| "2026-11-23T00:01:00.000Z".to_owned()),
            status,
            segment: 0,
            segments: vec![ChapterProgressSegment {
                section: "测试".to_owned(),
                stations: vec![ChapterProgressStation {
                    index: 0,
                    target: StationTarget::Map(MapReference {
                        map_id: 501,
                        name: None,
                    }),
                    do_action: PlanStationAction::Move,
                    status: ChapterStationStatus::Pending,
                    note: String::new(),
                }],
            }],
            fallbacks: Vec::new(),
            previous_exception: None,
            blocked_text: None,
        }
    }

    #[test]
    fn no_plan_and_no_progress_has_no_owner() {
        assert_eq!(owner_of(None, None), None);
    }

    #[test]
    fn submitted_plan_without_matching_progress_is_waiting() {
        assert_eq!(
            owner_of(Some(&plan(1)), None),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Waiting,
            })
        );
        assert_eq!(
            owner_of(
                Some(&plan(2)),
                Some(&progress(1, ChapterProgressStatus::Done))
            ),
            Some(ChapterOwner {
                chapter: 2,
                phase: ChapterOwnerPhase::Waiting,
            })
        );
    }

    #[test]
    fn running_and_blocked_take_ownership_by_progress_chapter() {
        assert_eq!(
            owner_of(
                Some(&plan(1)),
                Some(&progress(1, ChapterProgressStatus::Running))
            ),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Running,
            })
        );
        assert_eq!(
            owner_of(None, Some(&progress(3, ChapterProgressStatus::Blocked))),
            Some(ChapterOwner {
                chapter: 3,
                phase: ChapterOwnerPhase::Blocked,
            })
        );
    }

    #[test]
    fn done_exception_and_aborted_release_ownership_back_to_model() {
        assert_eq!(
            owner_of(
                Some(&plan(1)),
                Some(&progress(1, ChapterProgressStatus::Done))
            ),
            None
        );
        assert_eq!(
            owner_of(
                Some(&plan(1)),
                Some(&progress(1, ChapterProgressStatus::Exception))
            ),
            None
        );
        assert_eq!(
            owner_of(
                Some(&plan(1)),
                Some(&progress(1, ChapterProgressStatus::Aborted))
            ),
            None
        );
    }

    #[test]
    fn waiting_running_and_blocked_have_chinese_messages_ending_the_turn() {
        for phase in [
            ChapterOwnerPhase::Waiting,
            ChapterOwnerPhase::Running,
            ChapterOwnerPhase::Blocked,
        ] {
            let text = chapter_busy_text(ChapterOwner { chapter: 2, phase });
            assert!(text.contains("第 2 章"), "{text}");
            assert!(text.contains("这一轮到此结束"), "{text}");
            assert_eq!(
                check_chapter_tool_guard(
                    "chapter_status",
                    Some(ChapterOwner { chapter: 2, phase })
                ),
                None
            );
            assert_eq!(
                check_chapter_tool_guard("read_guide", Some(ChapterOwner { chapter: 2, phase })),
                Some(text)
            );
        }
    }

    #[test]
    fn chapter_gate_holds_submitted_waiting_state_and_can_be_cleared() {
        let gate = ChapterGate::new();
        assert_eq!(gate.current(), None);
        gate.submitted(&plan(1));
        assert_eq!(
            gate.current(),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Waiting,
            })
        );
        gate.clear();
        assert_eq!(gate.current(), None);
    }

    #[test]
    fn executing_owner_is_not_downgraded_to_waiting_before_first_progress_write() {
        let gate = ChapterGate::new();
        gate.executing(1);
        assert_eq!(
            gate.adopt(Some(&plan(1)), None),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Running,
            })
        );
        assert_eq!(
            gate.current(),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Running,
            })
        );
        gate.adopt(
            Some(&plan(1)),
            Some(&progress(1, ChapterProgressStatus::Done)),
        );
        assert_eq!(gate.current(), None);
    }
}
