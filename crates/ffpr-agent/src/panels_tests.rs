//! Offline unit tests for `crates/ffpr-agent/src/panels.rs` (tasks 177 and 181).
//!
//! Uses only synthetic self-authored fixtures in temporary directories; never connects to a real
//! game or bridge.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use agp_ui::panels::{ChecklistStatus, Panel, PanelSection, PanelSource, Tone};
use ffpr_io::replies::{AchievementAccount, AchievementDefinition, AchievementSave, Achievements};
use ffpr_module::cli::ExecuteMode;
use ffpr_planner::guide::{Guide, SteamSection};
use ffpr_runner::{
    BossReference, ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterPlanStore,
    ChapterProgressException, ChapterProgressStatus, ChapterStationStatus, ChestReference,
    EventReference, MapReference, PlanEquipMode, PlanExceptionKind, PlanPrep, PlanStation,
    PlanStationAction, ProgressStartOptions, SegmentPlan, StationTarget, block_chapter,
    finish_chapter, mark_station, new_chapter_progress, save_chapter_progress,
};
use ffpr_skills::progress::profiles::{AchievementInfo, GameProfile};
use tokio_util::sync::CancellationToken;

use crate::panels::{
    ACHIEVEMENTS_FAILURE_TTL, ACHIEVEMENTS_MAX_ROWS, ACHIEVEMENTS_SUCCESS_TTL, AchievementsCache,
    CacheOutcome, FfprPanelSource, NON_LIVE_ACHIEVEMENTS_TEXT, STALE_READ_NOTE, append_stale_note,
    build_achievements_error_panel, build_achievements_panel_from_data,
    build_achievements_panel_non_live, build_plan_panel, build_progress_panel,
    should_refresh_achievements,
};

const NOW_ISO: &str = "2026-12-16T02:00:00.000Z";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "ffpr-agent-panels-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn synthetic_guide() -> Guide {
    let mut walkthrough = Vec::with_capacity(76);
    for idx in 0..=75 {
        walkthrough.push(SteamSection {
            title: format!("测试区域{idx}"),
            text: String::new(),
            shops: None,
            treasures: None,
        });
    }
    Guide::new(
        walkthrough,
        BTreeMap::new(),
        Vec::new(),
        Vec::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    )
}

fn synthetic_plan(chapter: i64) -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter,
        goal: format!("通关第 {chapter} 章测试目标"),
        end_event: Some(EventReference {
            map_id: 102,
            file: "ev_test_end.json".to_owned(),
            entity_id: 9,
            name: Some("测试收尾事件".to_owned()),
        }),
        segments: vec![
            SegmentPlan {
                version: 2,
                index: 0,
                section: "第一段测试区".to_owned(),
                goal: "完成第一段".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Keep,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
                        index: 0,
                        target: StationTarget::Map(MapReference {
                            map_id: 101,
                            name: Some("北门入口".to_owned()),
                        }),
                        do_action: PlanStationAction::Move,
                        why: Some("进入区域".to_owned()),
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    },
                    PlanStation {
                        index: 1,
                        target: StationTarget::Chest(ChestReference {
                            map_id: 101,
                            flag_id: 12,
                            name: Some("测试宝箱".to_owned()),
                        }),
                        do_action: PlanStationAction::Open,
                        why: Some("顺路拿补给".to_owned()),
                        choose: None,
                        until: None,
                        items: None,
                        optional: Some(true),
                        book: None,
                    },
                ],
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            },
            SegmentPlan {
                version: 2,
                index: 1,
                section: "第二段首领房".to_owned(),
                goal: "击败首领".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Keep,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
                        index: 0,
                        target: StationTarget::Map(MapReference {
                            map_id: 102,
                            name: Some("深处走廊".to_owned()),
                        }),
                        do_action: PlanStationAction::Move,
                        why: None,
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    },
                    PlanStation {
                        index: 1,
                        target: StationTarget::Boss(BossReference {
                            group_id: 900,
                            name: Some("测试首领".to_owned()),
                        }),
                        do_action: PlanStationAction::Boss,
                        why: Some("过章首领".to_owned()),
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    },
                ],
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            },
        ],
        growth: Vec::new(),
        fallback: ChapterFallback {
            retries: 1,
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: None,
                tries: 1,
            },
            skip_optional: true,
            heal_below_pct: 30.0,
        },
        skipped: None,
        notes: None,
    }
}

fn find_stats(panel: &Panel) -> &[agp_ui::panels::StatItem] {
    panel
        .sections
        .iter()
        .find_map(|sec| match sec {
            PanelSection::Stats { items } => Some(items.as_slice()),
            _ => None,
        })
        .expect("panel must contain a stats section")
}

fn find_progress_bars(panel: &Panel) -> &[agp_ui::panels::ProgressItem] {
    panel
        .sections
        .iter()
        .find_map(|sec| match sec {
            PanelSection::Progress { items } => Some(items.as_slice()),
            _ => None,
        })
        .expect("panel must contain a progress section")
}

fn find_texts(panel: &Panel) -> Vec<(&str, Option<Tone>)> {
    panel
        .sections
        .iter()
        .filter_map(|sec| match sec {
            PanelSection::Text { text, tone } => Some((text.as_str(), *tone)),
            _ => None,
        })
        .collect()
}

fn find_checklists(panel: &Panel) -> Vec<(Option<&str>, &[agp_ui::panels::ChecklistItem])> {
    panel
        .sections
        .iter()
        .filter_map(|sec| match sec {
            PanelSection::Checklist { title, items } => Some((title.as_deref(), items.as_slice())),
            _ => None,
        })
        .collect()
}

#[test]
fn pure_panels_cover_no_plan_and_planning_states() {
    let guide = synthetic_guide();

    // 1. No plan and no progress at all -> Chapter 1, 0 / 23, planning.
    let progress = build_progress_panel(None, None, ExecuteMode::Live, Some(&guide), None);
    assert_eq!(progress.id, "progress");
    let stats = find_stats(&progress);
    assert_eq!(stats.len(), 3);
    assert_eq!(stats[0].value, "0 / 23");
    assert_eq!(stats[1].value, "第 1 章 测试区域1 → 测试区域3");
    assert_eq!(stats[2].value, "规划中");
    let bars = find_progress_bars(&progress);
    assert_eq!(bars.len(), 1);
    assert_eq!((bars[0].done, bars[0].total), (0, 23));
    assert!(find_texts(&progress).is_empty());

    let plan = build_plan_panel("ff5", None, None, ExecuteMode::Live, None);
    assert_eq!(plan.id, "plan");
    assert_eq!(plan.title, "第 1 章计划");
    let texts = find_texts(&plan);
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, "还没有计划，AI 正在规划第 1 章");

    // 2. Chapter 1 finished, AI now planning Chapter 2 (stale ch1 plan still on disk).
    let plan1 = synthetic_plan(1);
    let done1 = finish_chapter(
        &new_chapter_progress(&plan1, &ProgressStartOptions::new("ff5", NOW_ISO)),
        NOW_ISO,
    );
    let prog_ch2 = build_progress_panel(
        Some(&plan1),
        Some(&done1),
        ExecuteMode::Live,
        Some(&guide),
        None,
    );
    let stats2 = find_stats(&prog_ch2);
    assert_eq!(stats2[0].value, "1 / 23");
    assert_eq!(stats2[1].value, "第 2 章 测试区域4 → 测试区域7");
    assert_eq!(stats2[2].value, "规划中");

    let plan_ch2 = build_plan_panel("ff5", Some(&plan1), Some(&done1), ExecuteMode::Live, None);
    assert_eq!(plan_ch2.title, "第 2 章计划");
    assert_eq!(find_texts(&plan_ch2)[0].0, "还没有计划，AI 正在规划第 2 章");

    // 3. Chapter 2 plan submitted, waiting for executor.
    let plan2 = synthetic_plan(2);
    let waiting_prog = build_progress_panel(
        Some(&plan2),
        Some(&done1),
        ExecuteMode::Live,
        Some(&guide),
        None,
    );
    assert_eq!(find_stats(&waiting_prog)[2].value, "等待执行");
    let waiting_bars = find_progress_bars(&waiting_prog);
    assert_eq!((waiting_bars[1].done, waiting_bars[1].total), (0, 4));
    let waiting_plan = build_plan_panel("ff5", Some(&plan2), Some(&done1), ExecuteMode::Live, None);
    assert_eq!(waiting_plan.title, "第 2 章计划");
    assert_eq!(
        waiting_plan.subtitle.as_deref(),
        Some("通关第 2 章测试目标")
    );
    let waiting_lists = find_checklists(&waiting_plan);
    assert_eq!(waiting_lists.len(), 2);
    assert!(
        waiting_lists
            .iter()
            .flat_map(|(_, items)| items.iter())
            .all(|item| item.status == ChecklistStatus::Pending)
    );
}

#[test]
fn progress_panel_omits_station_bar_when_current_chapter_has_no_plan() {
    let guide = synthetic_guide();

    // 1. Fresh run with no plan/progress -> only the overall 23-chapter bar is shown.
    let fresh = build_progress_panel(None, None, ExecuteMode::Live, Some(&guide), None);
    let fresh_bars = find_progress_bars(&fresh);
    assert_eq!(fresh_bars.len(), 1);
    assert_eq!(fresh_bars[0].label, "全部 23 章");
    assert!(!fresh_bars.iter().any(|bar| bar.label.contains("站点")));

    // 2. Chapter 1 finished while Chapter 2 has no plan yet -> no "第 2 章站点 0 / 0" bar.
    let plan1 = synthetic_plan(1);
    let done1 = finish_chapter(
        &new_chapter_progress(&plan1, &ProgressStartOptions::new("ff5", NOW_ISO)),
        NOW_ISO,
    );
    let planning_ch2 = build_progress_panel(
        Some(&plan1),
        Some(&done1),
        ExecuteMode::Live,
        Some(&guide),
        None,
    );
    let ch2_bars = find_progress_bars(&planning_ch2);
    assert_eq!(ch2_bars.len(), 1);
    assert_eq!((ch2_bars[0].done, ch2_bars[0].total), (1, 23));
    assert!(!ch2_bars.iter().any(|bar| bar.label.contains("站点")));

    // 3. Once Chapter 2 plan is submitted, the station progress bar appears.
    let plan2 = synthetic_plan(2);
    let ready_ch2 = build_progress_panel(
        Some(&plan2),
        Some(&done1),
        ExecuteMode::Live,
        Some(&guide),
        None,
    );
    let ready_bars = find_progress_bars(&ready_ch2);
    assert_eq!(ready_bars.len(), 2);
    assert_eq!(ready_bars[1].label, "第 2 章站点");
    assert_eq!((ready_bars[1].done, ready_bars[1].total), (0, 4));
}

#[test]
fn pure_panels_show_running_active_station_and_segment_checklists() {
    let plan = synthetic_plan(3);
    let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff5", NOW_ISO));
    progress = mark_station(
        &progress,
        0,
        0,
        ChapterStationStatus::Done,
        "已进门",
        NOW_ISO,
    );
    progress = mark_station(
        &progress,
        0,
        1,
        ChapterStationStatus::Skipped,
        "可选跳过",
        NOW_ISO,
    );
    progress = mark_station(
        &progress,
        1,
        0,
        ChapterStationStatus::Current,
        "推进中",
        NOW_ISO,
    );

    let progress_panel =
        build_progress_panel(Some(&plan), Some(&progress), ExecuteMode::Live, None, None);
    let stats = find_stats(&progress_panel);
    assert_eq!(stats[0].value, "2 / 23");
    assert_eq!(stats[1].value, "第 3 章(攻略第 8–10 节)");
    assert_eq!(stats[2].value, "执行中");
    let bars = find_progress_bars(&progress_panel);
    assert_eq!((bars[0].done, bars[0].total), (2, 23));
    assert_eq!((bars[1].done, bars[1].total), (2, 4));

    let plan_panel = build_plan_panel("ff5", Some(&plan), Some(&progress), ExecuteMode::Live, None);
    assert_eq!(plan_panel.id, "plan");
    assert_eq!(plan_panel.title, "第 3 章计划");
    assert_eq!(plan_panel.subtitle.as_deref(), Some("通关第 3 章测试目标"));

    let lists = find_checklists(&plan_panel);
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0].0, Some("第一段测试区"));
    assert_eq!(lists[1].0, Some("第二段首领房"));

    assert_eq!(lists[0].1[0].status, ChecklistStatus::Done);
    assert!(lists[0].1[0].label.contains("北门入口"));
    assert_eq!(lists[0].1[0].detail.as_deref(), Some("已进门"));

    assert_eq!(lists[0].1[1].status, ChecklistStatus::Skipped);
    assert!(lists[0].1[1].label.contains("测试宝箱"));

    assert_eq!(lists[1].1[0].status, ChecklistStatus::Active);
    assert!(lists[1].1[0].label.contains("深处走廊"));

    assert_eq!(lists[1].1[1].status, ChecklistStatus::Pending);
    assert!(lists[1].1[1].label.contains("测试首领"));
    assert_eq!(lists[1].1[1].detail.as_deref(), Some("过章首领"));
}

#[test]
fn pure_panels_show_blocked_and_exception_with_bad_tone_reason() {
    let plan = synthetic_plan(4);
    let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff5", NOW_ISO));
    progress = mark_station(&progress, 0, 0, ChapterStationStatus::Done, "通过", NOW_ISO);
    progress = mark_station(
        &progress,
        0,
        1,
        ChapterStationStatus::Failed,
        "走不到宝箱",
        NOW_ISO,
    );
    let blocked = block_chapter(&progress, "第 1 段第 2 站卡住：门锁未开", NOW_ISO);

    let panel = build_progress_panel(Some(&plan), Some(&blocked), ExecuteMode::Live, None, None);
    assert_eq!(find_stats(&panel)[2].value, "阻塞");
    let texts = find_texts(&panel);
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, "第 1 段第 2 站卡住：门锁未开");
    assert_eq!(texts[0].1, Some(Tone::Bad));

    let plan_panel = build_plan_panel("ff5", Some(&plan), Some(&blocked), ExecuteMode::Live, None);
    let lists = find_checklists(&plan_panel);
    assert_eq!(lists[0].1[1].status, ChecklistStatus::Failed);

    let mut exception = progress.clone();
    exception.status = ChapterProgressStatus::Exception;
    exception.previous_exception = Some(ChapterProgressException {
        kind: PlanExceptionKind::Other,
        detail: "执行器意外崩溃".to_owned(),
    });
    let exc_panel =
        build_progress_panel(Some(&plan), Some(&exception), ExecuteMode::Live, None, None);
    assert_eq!(find_stats(&exc_panel)[2].value, "异常停止");
    let exc_texts = find_texts(&exc_panel);
    assert_eq!(exc_texts, vec![("执行器意外崩溃", Some(Tone::Bad))]);
}

#[test]
fn pure_panels_show_all_23_chapters_completed() {
    let guide = synthetic_guide();
    let plan23 = synthetic_plan(23);
    let mut prog23 = new_chapter_progress(&plan23, &ProgressStartOptions::new("ff5", NOW_ISO));
    prog23 = mark_station(&prog23, 0, 0, ChapterStationStatus::Done, "1", NOW_ISO);
    prog23 = mark_station(&prog23, 0, 1, ChapterStationStatus::Done, "2", NOW_ISO);
    prog23 = mark_station(&prog23, 1, 0, ChapterStationStatus::Done, "3", NOW_ISO);
    prog23 = mark_station(&prog23, 1, 1, ChapterStationStatus::Done, "4", NOW_ISO);
    let done23 = finish_chapter(&prog23, NOW_ISO);

    let panel = build_progress_panel(
        Some(&plan23),
        Some(&done23),
        ExecuteMode::Live,
        Some(&guide),
        None,
    );
    let stats = find_stats(&panel);
    assert_eq!(stats[0].value, "23 / 23");
    assert_eq!(stats[1].value, "第 23 章 测试区域72 → 测试区域75");
    assert_eq!(stats[2].value, "已完成");
    let bars = find_progress_bars(&panel);
    assert_eq!((bars[0].done, bars[0].total), (23, 23));
    assert_eq!((bars[1].done, bars[1].total), (4, 4));
    assert!(find_texts(&panel).is_empty());

    let plan_without_file = build_plan_panel("ff5", None, Some(&done23), ExecuteMode::Live, None);
    assert_eq!(plan_without_file.title, "第 23 章计划");
    assert_eq!(
        find_texts(&plan_without_file),
        vec![("全部 23 章已完成", Some(Tone::Good))]
    );
}

#[test]
fn achievements_panel_sorts_in_progress_first_counts_unlocked_and_caps_at_60_rows() {
    // Construct 65 synthetic achievements:
    // - 2 already unlocked (first in profile order)
    // - 60 untouched incomplete (0 progress)
    // - 3 in-progress incomplete (positive progress, placed at the end of the profile!)
    // Sorting must bring the 3 in-progress ones to the top, keep unlocked count = 2 / 65,
    // and truncate the table to 60 rows.
    let mut profile_achievements = Vec::new();
    let mut defs = Vec::new();
    let mut accounts = Vec::new();
    let mut flags = BTreeMap::new();

    for i in 0..2 {
        let api = format!("scenario_done_{i}");
        profile_achievements.push(AchievementInfo {
            api: api.clone(),
            name: format!("已解锁剧情{i}"),
            description: "测试".to_owned(),
            hidden: false,
        });
        defs.push(AchievementDefinition {
            id: Some(i),
            api: Some(api.clone()),
            r#type: Some(1),
            type_name: Some("Scenario".to_owned()),
            value: Some(1),
            condition: Some(100 + i),
            platform: Some(1),
        });
        accounts.push(AchievementAccount {
            api: Some(api),
            achieved: Some(true),
            current: Some(1),
            max: Some(1),
            name: None,
            description: None,
        });
        flags.insert((100 + i).to_string(), vec![Some(1), Some(0)]);
    }

    for i in 0..60 {
        let api = format!("scenario_zero_{i}");
        profile_achievements.push(AchievementInfo {
            api: api.clone(),
            name: format!("未开始剧情{i}"),
            description: "测试".to_owned(),
            hidden: false,
        });
        defs.push(AchievementDefinition {
            id: Some(100 + i),
            api: Some(api.clone()),
            r#type: Some(1),
            type_name: Some("Scenario".to_owned()),
            value: Some(1),
            condition: Some(200 + i),
            platform: Some(1),
        });
        accounts.push(AchievementAccount {
            api: Some(api),
            achieved: Some(false),
            current: Some(0),
            max: Some(1),
            name: None,
            description: None,
        });
        flags.insert((200 + i).to_string(), vec![Some(0), Some(0)]);
    }

    let in_progress_specs = [
        ("chest_50", "进行中宝箱", "ChestComplete", 50_i64),
        ("kill_100", "进行中击杀", "MonsterSubjugationCount", 100_i64),
        ("total_gil_5000", "进行中金币", "SlotTotalGil", 5000_i64),
    ];
    for (idx, (api, name, type_name, target)) in in_progress_specs.iter().enumerate() {
        profile_achievements.push(AchievementInfo {
            api: (*api).to_owned(),
            name: (*name).to_owned(),
            description: "测试".to_owned(),
            hidden: false,
        });
        defs.push(AchievementDefinition {
            id: Some(500 + idx as i64),
            api: Some((*api).to_owned()),
            r#type: Some(2),
            type_name: Some((*type_name).to_owned()),
            value: Some(*target),
            condition: None,
            platform: Some(1),
        });
        accounts.push(AchievementAccount {
            api: Some((*api).to_owned()),
            achieved: Some(false),
            current: Some(1),
            max: Some(*target),
            name: None,
            description: None,
        });
    }

    let profile = GameProfile {
        key: "ff5".to_owned(),
        hidden_item_achievement: None,
        chest_completion_achievement: None,
        achievements: profile_achievements,
        one_time_places: Vec::new(),
        bestiary_missables: Vec::new(),
        area_goals: Vec::new(),
        elements: BTreeMap::new(),
    };

    let data = Achievements {
        defs: Some(defs),
        account: Some(accounts),
        save: Some(AchievementSave {
            play_time: Some(3600.0),
            save_count: Some(2),
            gil: Some(1200),
            total_gil: Some(2500),
            kills: Some(42),
            battles: Some(20),
            chests: Some(17),
            open_chest_count: Some(17),
            hidden_items: Some(0),
            treasure: None,
            members: None,
            released_jobs: None,
            flags: Some(flags),
        }),
        treasure: None,
        bestiary: None,
    };

    let panel = build_achievements_panel_from_data(&data, &profile, Some(NOW_ISO.to_owned()));
    assert_eq!(panel.id, "achievements");
    let bars = find_progress_bars(&panel);
    assert_eq!(bars.len(), 1);
    assert_eq!((bars[0].done, bars[0].total), (2, 65));

    let table_rows = panel
        .sections
        .iter()
        .find_map(|sec| match sec {
            PanelSection::Table { columns, rows, .. } => {
                assert_eq!(columns.len(), 3);
                Some(rows.as_slice())
            }
            _ => None,
        })
        .expect("achievements panel must contain a table");
    assert_eq!(table_rows.len(), ACHIEVEMENTS_MAX_ROWS);

    // The 3 unlocked=false & has_progress=true rows must come first.
    assert_eq!(table_rows[0][0], "进行中宝箱");
    assert_eq!(table_rows[0][1], "17 / 50");
    assert_eq!(table_rows[0][2], "进行中");
    assert_eq!(table_rows[1][0], "进行中击杀");
    assert_eq!(table_rows[1][1], "42 / 100");
    assert_eq!(table_rows[1][2], "进行中");
    assert_eq!(table_rows[2][0], "进行中金币");
    assert_eq!(table_rows[2][1], "2,500 / 5,000");
    assert_eq!(table_rows[2][2], "进行中");
    // Followed by untouched incomplete rows.
    assert_eq!(table_rows[3][0], "未开始剧情0");
    assert_eq!(table_rows[3][2], "未解锁");
}

#[test]
fn achievements_non_live_and_error_panels_match_required_text_and_tone() {
    let sim = build_achievements_panel_non_live(None);
    assert_eq!(sim.id, "achievements");
    assert_eq!(find_texts(&sim)[0].0, NON_LIVE_ACHIEVEMENTS_TEXT);

    let err = build_achievements_error_panel("游戏没有启动", None);
    assert_eq!(err.id, "achievements");
    assert_eq!(
        find_texts(&err),
        vec![("读不到成就：游戏没有启动", Some(Tone::Warn))]
    );

    // Title screen (no save and no account data yet) degrades to a warn callout with Failure TTL.
    let empty_profile = GameProfile {
        key: "ff5".to_owned(),
        hidden_item_achievement: None,
        chest_completion_achievement: None,
        achievements: Vec::new(),
        one_time_places: Vec::new(),
        bestiary_missables: Vec::new(),
        area_goals: Vec::new(),
        elements: BTreeMap::new(),
    };
    let title_data = Achievements {
        defs: None,
        account: None,
        save: None,
        treasure: None,
        bestiary: None,
    };
    let (title_panel, title_outcome) =
        crate::panels::evaluate_achievements_data(&title_data, &empty_profile, None);
    assert_eq!(title_outcome, CacheOutcome::Failure);
    let title_texts = find_texts(&title_panel);
    assert_eq!(title_texts.len(), 1);
    assert!(title_texts[0].0.starts_with("读不到成就："));
    assert_eq!(title_texts[0].1, Some(Tone::Warn));

    // When profile file is absent, falls back to account names from the bridge reply.
    let account_only = Achievements {
        defs: None,
        account: Some(vec![
            AchievementAccount {
                api: Some("a1".to_owned()),
                achieved: Some(true),
                current: Some(1),
                max: Some(1),
                name: Some("风之水晶".to_owned()),
                description: None,
            },
            AchievementAccount {
                api: Some("a2".to_owned()),
                achieved: Some(false),
                current: Some(3),
                max: Some(10),
                name: Some("青魔初学".to_owned()),
                description: None,
            },
        ]),
        save: None,
        treasure: None,
        bestiary: None,
    };
    let (fallback_panel, fallback_outcome) =
        crate::panels::evaluate_achievements_data(&account_only, &empty_profile, None);
    assert_eq!(fallback_outcome, CacheOutcome::Success);
    let bars = find_progress_bars(&fallback_panel);
    assert_eq!((bars[0].done, bars[0].total), (1, 2));
    let rows = fallback_panel
        .sections
        .iter()
        .find_map(|sec| match sec {
            PanelSection::Table { rows, .. } => Some(rows.as_slice()),
            _ => None,
        })
        .expect("fallback table");
    assert_eq!(rows[0][0], "青魔初学");
    assert_eq!(rows[0][2], "进行中");
    assert_eq!(rows[1][0], "风之水晶");
    assert_eq!(rows[1][2], "已解锁");
}

#[tokio::test]
async fn achievements_cache_enforces_60s_success_and_20s_failure_ttls() {
    let t0 = Instant::now();
    assert!(should_refresh_achievements(None, t0));
    assert!(!should_refresh_achievements(
        Some((t0, CacheOutcome::Success)),
        t0 + Duration::from_secs(59),
    ));
    assert!(should_refresh_achievements(
        Some((t0, CacheOutcome::Success)),
        t0 + ACHIEVEMENTS_SUCCESS_TTL,
    ));
    assert!(!should_refresh_achievements(
        Some((t0, CacheOutcome::Failure)),
        t0 + Duration::from_secs(19),
    ));
    assert!(should_refresh_achievements(
        Some((t0, CacheOutcome::Failure)),
        t0 + ACHIEVEMENTS_FAILURE_TTL,
    ));

    let calls = Arc::new(AtomicUsize::new(0));
    let mut cache = AchievementsCache::new();

    // First call at t0 succeeds -> fetched once.
    let c1 = Arc::clone(&calls);
    let p1 = cache
        .get_or_fetch(t0, || async move {
            let n = c1.fetch_add(1, Ordering::SeqCst) + 1;
            (
                build_achievements_error_panel(&format!("ok-{n}"), None),
                CacheOutcome::Success,
            )
        })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Polls at +3s, +30s, +59s all hit cache without invoking fetcher.
    for secs in [3, 30, 59] {
        let c = Arc::clone(&calls);
        let cached = cache
            .get_or_fetch(t0 + Duration::from_secs(secs), || async move {
                c.fetch_add(1, Ordering::SeqCst);
                (
                    build_achievements_error_panel("should-not-run", None),
                    CacheOutcome::Success,
                )
            })
            .await;
        assert_eq!(cached, p1);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // At +60s, cache expires and switches to a Failure result (20s TTL).
    let t1 = t0 + ACHIEVEMENTS_SUCCESS_TTL;
    let c2 = Arc::clone(&calls);
    let p2 = cache
        .get_or_fetch(t1, || async move {
            c2.fetch_add(1, Ordering::SeqCst);
            (
                build_achievements_error_panel("bridge-down", None),
                CacheOutcome::Failure,
            )
        })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        find_texts(&p2),
        vec![("读不到成就：bridge-down", Some(Tone::Warn))]
    );

    // Within 20s of failure (+15s), still cached.
    let c3 = Arc::clone(&calls);
    let p2_cached = cache
        .get_or_fetch(t1 + Duration::from_secs(15), || async move {
            c3.fetch_add(1, Ordering::SeqCst);
            (
                build_achievements_error_panel("should-not-run", None),
                CacheOutcome::Failure,
            )
        })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(p2_cached, p2);

    // At +20s after failure, retries.
    let c4 = Arc::clone(&calls);
    let _p3 = cache
        .get_or_fetch(t1 + ACHIEVEMENTS_FAILURE_TTL, || async move {
            c4.fetch_add(1, Ordering::SeqCst);
            (
                build_achievements_error_panel("recovered", None),
                CacheOutcome::Success,
            )
        })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn panel_source_keeps_last_good_result_with_stale_subtitle_on_corrupt_json() {
    let temp = TempDir::new("stale-fallback");
    let deps_dir = temp.path();
    let run_dir = deps_dir.join("run");
    fs::create_dir_all(&run_dir).expect("mkdir run");

    let cancel = CancellationToken::new();
    let plan = synthetic_plan(2);
    let plan_path = run_dir.join("chapter-plan-ff5.json");
    let progress_path = run_dir.join("chapter-progress-ff5.json");

    let mut store = ChapterPlanStore::load("ff5", Some(&plan_path), &cancel)
        .await
        .expect("init store");
    store.save(&plan, &cancel).await.expect("save plan");
    let mut prog = new_chapter_progress(&plan, &ProgressStartOptions::new("ff5", NOW_ISO));
    prog = mark_station(&prog, 0, 0, ChapterStationStatus::Current, "", NOW_ISO);
    save_chapter_progress("ff5", &prog, Some(&progress_path), &cancel)
        .await
        .expect("save progress");

    let source = FfprPanelSource::new("ff5", deps_dir.to_path_buf(), ExecuteMode::Sim);
    let initial = source.panels(&cancel).await.expect("initial read");
    assert_eq!(initial.len(), 3);
    assert!(
        !initial[0]
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains(STALE_READ_NOTE)
    );
    assert_eq!(initial[1].title, "第 2 章计划");

    // Simulate a half-written progress file -> must return previous panels with stale subtitle.
    fs::write(&progress_path, "{\"game\":\"ff5\",\"chapter\":").expect("write truncated json");
    let stale = source.panels(&cancel).await.expect("stale fallback read");
    assert_eq!(stale.len(), 3);
    assert!(
        stale[0]
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains(STALE_READ_NOTE)
    );
    assert!(
        stale[1]
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains(STALE_READ_NOTE)
    );
    // Repeated stale note helper never duplicates the message.
    assert_eq!(
        append_stale_note(stale[0].subtitle.clone()),
        stale[0].subtitle
    );

    // Restore valid progress -> stale note disappears.
    save_chapter_progress("ff5", &prog, Some(&progress_path), &cancel)
        .await
        .expect("restore progress");
    let recovered = source.panels(&cancel).await.expect("recovered read");
    assert!(
        !recovered[0]
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains(STALE_READ_NOTE)
    );
    assert!(
        !recovered[1]
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains(STALE_READ_NOTE)
    );
}

#[tokio::test]
async fn panel_source_returns_three_panels_in_sim_mode() {
    let temp = TempDir::new("panel-source-sim");
    let deps_dir = temp.path().join("deps");
    let run_dir = deps_dir.join("run");
    fs::create_dir_all(&run_dir).expect("mkdir run");

    let cancel = CancellationToken::new();
    let plan = synthetic_plan(1);
    let plan_path = run_dir.join("chapter-plan-ff5.json");
    let progress_path = run_dir.join("chapter-progress-ff5.json");
    let mut store = ChapterPlanStore::load("ff5", Some(&plan_path), &cancel)
        .await
        .expect("init store");
    store.save(&plan, &cancel).await.expect("save plan");
    let mut prog = new_chapter_progress(&plan, &ProgressStartOptions::new("ff5", NOW_ISO));
    prog = mark_station(&prog, 0, 0, ChapterStationStatus::Current, "出发", NOW_ISO);
    save_chapter_progress("ff5", &prog, Some(&progress_path), &cancel)
        .await
        .expect("save progress");

    let source = FfprPanelSource::new("ff5", deps_dir, ExecuteMode::Sim);
    let panels = source.panels(&cancel).await.expect("read three panels");
    assert_eq!(panels.len(), 3);
    let ids: Vec<&str> = panels.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["progress", "plan", "achievements"]);
    assert_eq!(find_stats(&panels[0])[2].value, "执行中");
    assert_eq!(
        find_checklists(&panels[1])[0].1[0].status,
        ChecklistStatus::Active
    );
    assert_eq!(find_texts(&panels[2])[0].0, NON_LIVE_ACHIEVEMENTS_TEXT);
}
