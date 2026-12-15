//! Ported `test/planner/gate/check.test.ts` and `real-data.test.ts`.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use ffpr_data::shared::Env;
use ffpr_data::{
    BoundObjectKind, Condition, FlagGraph, FlagState, GameData, PathCondition, PathNode,
    ScriptEffectPayload, StateKind, ValueOperand, has_verified_game_export, load_flag_graph,
    load_game_data, monster_by_id,
};
use ffpr_runner::plan::{
    BossReference, ChapterBossLostFallback, ChapterFallback, ChapterGrowthTarget, ChapterPlan,
    ChapterSkipped, ChestReference, EventReference, GrindUntil, HiddenItemReference, MapReference,
    NpcReference, PlanBattle, PlanBoss, PlanChoose, PlanEquipMode, PlanPrep, PlanPrepPurchase,
    PlanPurchase, PlanStation, PlanStationAction, SavePointReference, SegmentPlan, ShopReference,
    StationTarget,
};
use ffpr_skills::battle::rules::Strategy;

use super::check::check_plan_against_data;
use super::types::{GateOptions, GateProblem, GateResult, GateSeverity};

const FIXTURE_DEPS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test/fixtures/planner/gate/deps"
);

struct Fixture {
    data: Arc<GameData>,
    graph: FlagGraph,
}

static FIXTURE: OnceLock<Fixture> = OnceLock::new();

fn fixture() -> &'static Fixture {
    FIXTURE.get_or_init(|| {
        let env = Env::from_pairs([
            ("FFPR_DEPS", FIXTURE_DEPS),
            ("FFPR_GAME_EXPORT", FIXTURE_DEPS),
        ]);
        let data = load_game_data("ff5", &env).expect("fixture game data loads");
        let graph = load_flag_graph("ff5", &env).expect("fixture flag graph loads");
        Fixture { data, graph }
    })
}

fn map_target(map_id: i64) -> StationTarget {
    StationTarget::Map(MapReference { map_id, name: None })
}

fn chest_target(flag_id: i64, map_id: i64) -> StationTarget {
    StationTarget::Chest(ChestReference {
        map_id,
        flag_id,
        name: None,
    })
}

fn event_target(entity_id: i64, map_id: i64, file: &str) -> StationTarget {
    StationTarget::Event(EventReference {
        map_id,
        file: file.to_owned(),
        entity_id,
        name: None,
    })
}

fn npc_ref(entity_id: i64, map_id: i64, file: &str) -> NpcReference {
    NpcReference {
        map_id,
        file: file.to_owned(),
        entity_id,
        name: None,
    }
}

fn npc_target(entity_id: i64, map_id: i64, file: &str) -> StationTarget {
    StationTarget::Npc(npc_ref(entity_id, map_id, file))
}

fn hidden_target(flag_id: i64) -> StationTarget {
    StationTarget::HiddenItem(HiddenItemReference {
        map_id: 501,
        flag_id: Some(flag_id),
        cell: None,
        content_id: None,
        name: None,
    })
}

fn boss_ref(group_id: i64) -> BossReference {
    BossReference {
        group_id,
        name: None,
    }
}

fn boss_target(group_id: i64) -> StationTarget {
    StationTarget::Boss(boss_ref(group_id))
}

fn shop_ref(shop_id: i64) -> ShopReference {
    ShopReference {
        shop_id,
        name: None,
    }
}

fn shop_target(shop_id: i64) -> StationTarget {
    StationTarget::Shop(shop_ref(shop_id))
}

struct StationInput {
    target: StationTarget,
    do_action: PlanStationAction,
    choose: Option<PlanChoose>,
    items: Option<Vec<PlanPurchase>>,
    until: Option<GrindUntil>,
    optional: Option<bool>,
}

fn station(target: StationTarget, do_action: PlanStationAction) -> StationInput {
    StationInput {
        target,
        do_action,
        choose: None,
        items: None,
        until: None,
        optional: None,
    }
}

impl StationInput {
    fn choose(mut self, choose: PlanChoose) -> Self {
        self.choose = Some(choose);
        self
    }

    fn items(mut self, items: Vec<PlanPurchase>) -> Self {
        self.items = Some(items);
        self
    }

    fn until(mut self, until: GrindUntil) -> Self {
        self.until = Some(until);
        self
    }
}

fn default_prep() -> PlanPrep {
    PlanPrep {
        jobs: Vec::new(),
        equip: PlanEquipMode::Optimize,
        buy: Vec::new(),
        rows: Vec::new(),
    }
}

fn default_fallback() -> ChapterFallback {
    ChapterFallback {
        retries: 1,
        boss_lost: ChapterBossLostFallback {
            levels: 1,
            where_map: None,
            tries: 1,
        },
        skip_optional: true,
        heal_below_pct: 30.0,
    }
}

struct PlanInput {
    stations: Vec<StationInput>,
    prep: PlanPrep,
    battle: Vec<PlanBattle>,
    bosses: Vec<PlanBoss>,
    growth: Vec<ChapterGrowthTarget>,
    fallback: Option<ChapterFallback>,
    skipped: Option<Vec<ChapterSkipped>>,
}

impl Default for PlanInput {
    fn default() -> Self {
        Self {
            stations: Vec::new(),
            prep: default_prep(),
            battle: Vec::new(),
            bosses: Vec::new(),
            growth: Vec::new(),
            fallback: None,
            skipped: None,
        }
    }
}

fn make_plan(input: PlanInput) -> ChapterPlan {
    let stations: Vec<PlanStation> = input
        .stations
        .into_iter()
        .enumerate()
        .map(|(index, station)| PlanStation {
            index: index as i64,
            target: station.target,
            do_action: station.do_action,
            why: None,
            choose: station.choose,
            until: station.until,
            items: station.items,
            optional: station.optional,
            book: None,
        })
        .collect();
    ChapterPlan {
        version: 2,
        chapter: 1,
        goal: "测试章".to_owned(),
        end_event: Some(EventReference {
            map_id: 501,
            file: "ev_gate.json".to_owned(),
            entity_id: 2,
            name: None,
        }),
        segments: vec![SegmentPlan {
            version: 2,
            index: 0,
            section: "Gate".to_owned(),
            goal: "测试段".to_owned(),
            prep: input.prep,
            stations,
            battle: input.battle,
            bosses: input.bosses,
            turn_back: Vec::new(),
            notes: None,
            dropped: None,
        }],
        growth: input.growth,
        fallback: input.fallback.unwrap_or_else(default_fallback),
        skipped: input.skipped,
        notes: None,
    }
}

fn check_with(plan: &ChapterPlan, options: GateOptions<'_>) -> GateResult {
    check_plan_against_data(plan, &fixture().data, options)
}

fn check(plan: &ChapterPlan) -> GateResult {
    check_with(
        plan,
        GateOptions {
            flag_graph: Some(&fixture().graph),
            initial_flags: None,
        },
    )
}

fn severity_problems(result: &GateResult, severity: GateSeverity) -> Vec<&GateProblem> {
    result
        .problems
        .iter()
        .filter(|problem| problem.severity == severity)
        .collect()
}

fn reasons(result: &GateResult) -> String {
    result
        .problems
        .iter()
        .map(|problem| format!("{}:{}", problem.severity, problem.reason))
        .collect::<Vec<_>>()
        .join("\n")
}

#[track_caller]
fn failure<'a>(result: &'a GateResult, fragment: &str) -> &'a GateProblem {
    severity_problems(result, GateSeverity::Reject)
        .into_iter()
        .find(|problem| problem.reason.contains(fragment))
        .unwrap_or_else(|| panic!("没有找到含「{fragment}」的退回：\n{}", reasons(result)))
}

#[track_caller]
fn warning<'a>(result: &'a GateResult, fragment: &str) -> &'a GateProblem {
    severity_problems(result, GateSeverity::Warning)
        .into_iter()
        .find(|problem| problem.reason.contains(fragment))
        .unwrap_or_else(|| panic!("没有找到含「{fragment}」的警告：\n{}", reasons(result)))
}

#[test]
fn passes_when_every_reference_resolves_uniquely() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(map_target(501), PlanStationAction::Move),
            station(chest_target(11, 501), PlanStationAction::Open),
        ],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    assert!(result.problems.is_empty());
}

#[test]
fn rejects_missing_map_reference() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(map_target(999), PlanStationAction::Move)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "地图 999");
}

#[test]
fn rejects_missing_object_reference() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(chest_target(77, 501), PlanStationAction::Open)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "没有找到");
}

#[test]
fn rejects_ambiguous_object_and_lists_candidates() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(8, 501, "ev_gate.json"),
            PlanStationAction::Story,
        )],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "引用键不唯一");
    assert!(problem.candidates.iter().any(|c| c.contains("重复甲")));
    assert!(problem.candidates.iter().any(|c| c.contains("重复乙")));
}

#[test]
fn unflagged_hidden_item_needs_cell_and_content_id_to_resolve_uniquely() {
    let pass = check(&make_plan(PlanInput {
        stations: vec![station(
            StationTarget::HiddenItem(HiddenItemReference {
                map_id: 501,
                flag_id: None,
                cell: Some([4, 4]),
                content_id: Some(76),
                name: None,
            }),
            PlanStationAction::Open,
        )],
        ..PlanInput::default()
    }));
    assert!(pass.ok, "{}", reasons(&pass));
    let fail = check(&make_plan(PlanInput {
        stations: vec![station(
            StationTarget::HiddenItem(HiddenItemReference {
                map_id: 501,
                flag_id: None,
                cell: Some([4, 4]),
                content_id: None,
                name: None,
            }),
            PlanStationAction::Open,
        )],
        ..PlanInput::default()
    }));
    assert!(!fail.ok);
    failure(&fail, "引用键不唯一");
}

#[test]
fn chest_on_wall_is_reachable_from_a_standable_neighbour() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(chest_target(12, 501), PlanStationAction::Open)],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn chest_surrounded_by_walls_is_rejected_with_nearby_standable_cells() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(chest_target(13, 501), PlanStationAction::Open)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "四邻也不可站");
    assert_eq!(problem.station, Some(0));
}

#[test]
fn map_without_collision_only_warns_unverifiable() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(chest_target(21, 502), PlanStationAction::Open)],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "没有碰撞数据");
}

#[test]
fn story_flags_advance_by_previous_station_effects() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(
                event_target(1, 501, "ev_gate.json"),
                PlanStationAction::Story,
            ),
            station(
                event_target(2, 501, "ev_gate.json"),
                PlanStationAction::Story,
            ),
        ],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn missing_flag_rejects_and_names_events_that_set_it() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(2, 501, "ev_gate.json"),
            PlanStationAction::Story,
        )],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "缺旗标 GateFlag[1]");
    assert!(problem.reason.contains("当前 GateFlag[1]=0"));
    assert!(problem.reason.contains("放在本站之前"));
    assert!(problem.candidates.iter().any(|c| c.contains("剧情起")));
}

#[test]
fn closing_event_requires_main_story_stations_and_full_chain_passes() {
    let serialized = serde_json::to_string(&fixture().graph).expect("serialize graph");
    let mut parsed: FlagGraph =
        serde_json::from_str(&serialized.replace("GateFlag", "ScenarioFlag1"))
            .expect("parse scenario graph");
    let first_write = parsed
        .nodes
        .iter()
        .find(|node| node.entity_id == Some(1))
        .and_then(|node| node.writes.first())
        .cloned()
        .expect("first write exists");
    for node in &mut parsed.nodes {
        if node.layer.is_none() {
            node.layer = Some("ev_gate".to_owned());
        }
        if node.entity_id == Some(2) {
            let mut write = first_write.clone();
            write.index = 2;
            node.writes = vec![write];
        }
    }
    let full = check_with(
        &make_plan(PlanInput {
            stations: vec![
                station(
                    event_target(1, 501, "ev_gate.json"),
                    PlanStationAction::Story,
                ),
                station(
                    event_target(2, 501, "ev_gate.json"),
                    PlanStationAction::Story,
                ),
            ],
            ..PlanInput::default()
        }),
        GateOptions {
            flag_graph: Some(&parsed),
            initial_flags: None,
        },
    );
    assert!(full.ok, "{}", reasons(&full));
    assert!(
        !full
            .problems
            .iter()
            .any(|problem| problem.reason.contains("必经剧情缺少"))
    );

    let missing = check_with(
        &make_plan(PlanInput::default()),
        GateOptions {
            flag_graph: Some(&parsed),
            initial_flags: None,
        },
    );
    assert!(!missing.ok);
    let problem = failure(&missing, "必经剧情缺少对应的剧情站或选项站");
    assert!(problem.reason.contains("ev_gate.json#1"));
    assert!(problem.reason.contains("剧情起"));
    assert!(problem.reason.contains("补 do=story 站"));
    assert!(problem.reason.contains("do=choose 和 choose"));
}

#[test]
fn story_station_without_flag_graph_only_warns_unverifiable() {
    let result = check_with(
        &make_plan(PlanInput {
            stations: vec![station(
                event_target(2, 501, "ev_gate.json"),
                PlanStationAction::Story,
            )],
            ..PlanInput::default()
        }),
        GateOptions::default(),
    );
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "没有提供旗标图");
}

#[test]
fn story_station_with_missing_script_only_warns_unverifiable() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(5, 501, "ev_gate.json"),
            PlanStationAction::Story,
        )],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "无法确认");
}

#[test]
fn boss_group_with_encount_boss_event_passes() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(boss_target(901), PlanStationAction::Boss)],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn solid_boss_on_wall_is_examined_from_a_neighbour() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(boss_target(904), PlanStationAction::Boss)],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn solid_story_event_on_wall_is_examined_from_a_neighbour() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(9, 501, "ev_gate.json"),
            PlanStationAction::Story,
        )],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn encounter_group_without_encount_boss_rejects_with_battle_event_candidates() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(boss_target(903), PlanStationAction::Boss)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "EncountBoss");
    assert!(
        problem
            .candidates
            .iter()
            .any(|candidate| candidate.contains("EncountBoss 组 901"))
    );
}

#[test]
fn boss_event_on_wall_rejects() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(boss_target(902), PlanStationAction::Boss)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "是墙");
}

#[test]
fn missing_boss_group_rejects() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(boss_target(999), PlanStationAction::Boss)],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "没有找到遇敌组 999");
}

#[test]
fn boss_station_without_flag_graph_only_warns_unverifiable() {
    let result = check_with(
        &make_plan(PlanInput {
            stations: vec![station(boss_target(901), PlanStationAction::Boss)],
            ..PlanInput::default()
        }),
        GateOptions::default(),
    );
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "没有提供旗标图");
}

#[test]
fn shop_sells_listed_items() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(shop_target(601), PlanStationAction::Buy).items(vec![
                PlanPurchase {
                    item: "测试药水".to_owned(),
                    count: 2,
                },
                PlanPurchase {
                    item: "72".to_owned(),
                    count: 1,
                },
            ]),
        ],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn shop_not_selling_item_rejects_and_lists_shelf() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(shop_target(601), PlanStationAction::Buy).items(vec![PlanPurchase {
                item: "测试以太".to_owned(),
                count: 1,
            }]),
        ],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "不卖「测试以太」");
    assert!(
        problem
            .candidates
            .iter()
            .any(|candidate| candidate.contains("测试药水"))
    );
}

#[test]
fn shop_without_clerks_only_warns_unverifiable() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(shop_target(602), PlanStationAction::Buy).items(vec![PlanPurchase {
                item: "测试以太".to_owned(),
                count: 1,
            }]),
        ],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "没有店员");
}

#[test]
fn script_choice_indices_pass() {
    for plan in [
        make_plan(PlanInput {
            stations: vec![
                station(
                    event_target(4, 501, "ev_gate.json"),
                    PlanStationAction::Choose,
                )
                .choose(PlanChoose::Index(0)),
            ],
            ..PlanInput::default()
        }),
        make_plan(PlanInput {
            stations: vec![
                station(
                    npc_target(20, 501, "entity_default.json"),
                    PlanStationAction::Choose,
                )
                .choose(PlanChoose::Index(1)),
            ],
            ..PlanInput::default()
        }),
    ] {
        let result = check(&plan);
        assert!(result.ok, "{}", reasons(&result));
    }
}

#[test]
fn select_mode_zero_accepts_zero_and_rejects_two() {
    let mut single_branch_graph = fixture().graph.clone();
    for node in &mut single_branch_graph.nodes {
        if node.entity_id != Some(20) || node.object_kind != BoundObjectKind::Npc {
            continue;
        }
        for entry in &mut node.effects {
            if let ScriptEffectPayload::Choice { mode, .. } = &mut entry.effect.payload {
                *mode = Some(0);
            }
        }
        node.reads.retain(|read| {
            !matches!(
                read.path.node(),
                PathNode::Atom {
                    condition: Condition::Comparison {
                        right: ValueOperand::Immediate { value: 0 },
                        ..
                    }
                }
            )
        });
    }
    let pass_zero = check_with(
        &make_plan(PlanInput {
            stations: vec![
                station(
                    npc_target(20, 501, "entity_default.json"),
                    PlanStationAction::Choose,
                )
                .choose(PlanChoose::Index(0)),
            ],
            ..PlanInput::default()
        }),
        GateOptions {
            flag_graph: Some(&single_branch_graph),
            initial_flags: None,
        },
    );
    assert!(pass_zero.ok, "{}", reasons(&pass_zero));

    let reject_two = check_with(
        &make_plan(PlanInput {
            stations: vec![
                station(
                    npc_target(20, 501, "entity_default.json"),
                    PlanStationAction::Choose,
                )
                .choose(PlanChoose::Index(2)),
            ],
            ..PlanInput::default()
        }),
        GateOptions {
            flag_graph: Some(&single_branch_graph),
            initial_flags: None,
        },
    );
    assert!(!reject_two.ok);
    failure(&reject_two, "选项序号 2");
}

#[test]
fn choice_index_not_in_branch_rejects_and_lists_available_indices() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(
                event_target(4, 501, "ev_gate.json"),
                PlanStationAction::Choose,
            )
            .choose(PlanChoose::Index(5)),
        ],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    let problem = failure(&result, "选项序号 5");
    assert!(
        problem
            .candidates
            .iter()
            .any(|candidate| candidate.contains("0、1"))
    );
}

#[test]
fn choice_text_warns_when_script_has_no_option_text() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(
                event_target(4, 501, "ev_gate.json"),
                PlanStationAction::Choose,
            )
            .choose(PlanChoose::Text("是".to_owned())),
        ],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "没有选项文字");
}

#[test]
fn script_without_select_rejects_choose_station() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(
                event_target(1, 501, "ev_gate.json"),
                PlanStationAction::Choose,
            )
            .choose(PlanChoose::Index(0)),
        ],
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "没有 Select");
}

#[test]
fn skipping_chest_still_available_elsewhere_does_not_warn() {
    let skipped = ChapterSkipped::Chest {
        target: ChestReference {
            map_id: 501,
            flag_id: 11,
            name: None,
        },
        why: "以后再说".to_owned(),
    };
    let result = check(&make_plan(PlanInput {
        skipped: Some(vec![skipped]),
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    assert!(result.problems.is_empty());
}

#[test]
fn skipping_only_source_chest_warns() {
    let skipped = ChapterSkipped::Chest {
        target: ChestReference {
            map_id: 501,
            flag_id: 14,
            name: None,
        },
        why: "以后再说".to_owned(),
    };
    let result = check(&make_plan(PlanInput {
        skipped: Some(vec![skipped]),
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "唯一来源");
}

#[test]
fn skipping_boss_boss_bestiary_and_boss_blue_magic_warn() {
    let result = check(&make_plan(PlanInput {
        skipped: Some(vec![
            ChapterSkipped::Boss {
                target: boss_ref(901),
                why: "不打".to_owned(),
            },
            ChapterSkipped::Bestiary {
                monster_id: 61,
                name: None,
                why: "不登记".to_owned(),
            },
            ChapterSkipped::BlueMagic {
                content_id: 900,
                name: None,
                why: "不学".to_owned(),
            },
        ]),
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    assert_eq!(severity_problems(&result, GateSeverity::Warning).len(), 3);
    warning(&result, "首领战通常只打一次");
    warning(&result, "它是首领");
    warning(&result, "只有首领");
}

#[test]
fn skipping_blue_magic_taught_by_non_boss_does_not_warn() {
    let result = check(&make_plan(PlanInput {
        skipped: Some(vec![ChapterSkipped::BlueMagic {
            content_id: 901,
            name: None,
            why: "不学".to_owned(),
        }]),
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    assert!(result.problems.is_empty());
}

#[test]
fn skipping_missing_bestiary_or_magic_id_rejects() {
    let result = check(&make_plan(PlanInput {
        skipped: Some(vec![
            ChapterSkipped::Bestiary {
                monster_id: 999,
                name: None,
                why: "不登记".to_owned(),
            },
            ChapterSkipped::BlueMagic {
                content_id: 999,
                name: None,
                why: "不学".to_owned(),
            },
        ]),
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "怪物 999");
    failure(&result, "魔法 999");
}

#[test]
fn chapter_level_map_growth_and_battle_references_pass() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(map_target(501), PlanStationAction::Grind).until(GrindUntil {
                bestiary: Some(vec![961]),
                blue_magic: Some(vec![900]),
                battles: Some(1),
                minutes: None,
            }),
        ],
        battle: vec![PlanBattle {
            maps: vec![501],
            tables: Vec::new(),
        }],
        growth: vec![ChapterGrowthTarget {
            before: 0,
            level: Some(5),
            gil: None,
            where_map: MapReference {
                map_id: 501,
                name: None,
            },
            why: "测试刷级".to_owned(),
            max_minutes: 10.0,
        }],
        fallback: Some(ChapterFallback {
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: Some(MapReference {
                    map_id: 501,
                    name: None,
                }),
                tries: 1,
            },
            ..default_fallback()
        }),
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn grind_until_wrong_monster_id_rejects_with_book_name_and_monster_id_candidates() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(map_target(501), PlanStationAction::Grind).until(GrindUntil {
                bestiary: Some(vec![61]),
                minutes: Some(1.0),
                ..GrindUntil::default()
            }),
        ],
        ..PlanInput::default()
    }));
    let problem = result
        .problems
        .iter()
        .find(|entry| entry.reason.contains("误写了怪物 id"))
        .expect("problem missing");
    assert!(
        problem
            .candidates
            .iter()
            .any(|entry| entry.contains("图鉴 961"))
    );
    assert!(
        problem
            .candidates
            .iter()
            .any(|entry| entry.contains("测试首领"))
    );
    assert!(
        problem
            .candidates
            .iter()
            .any(|entry| entry.contains("怪物 id 61"))
    );
}

#[test]
fn missing_chapter_level_map_growth_battle_and_grind_references_reject() {
    let result = check(&make_plan(PlanInput {
        stations: vec![
            station(map_target(501), PlanStationAction::Grind).until(GrindUntil {
                bestiary: Some(vec![999]),
                blue_magic: Some(vec![999]),
                battles: Some(1),
                minutes: None,
            }),
        ],
        battle: vec![PlanBattle {
            maps: vec![999],
            tables: Vec::new(),
        }],
        growth: vec![ChapterGrowthTarget {
            before: 0,
            level: Some(5),
            gil: None,
            where_map: MapReference {
                map_id: 999,
                name: None,
            },
            why: "测试刷级".to_owned(),
            max_minutes: 10.0,
        }],
        fallback: Some(ChapterFallback {
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: Some(MapReference {
                    map_id: 999,
                    name: None,
                }),
                tries: 1,
            },
            ..default_fallback()
        }),
        ..PlanInput::default()
    }));
    assert!(!result.ok);
    failure(&result, "图鉴 999");
    failure(&result, "魔法 999");
    failure(&result, "地图 999");
    assert!(result.blocking >= 4);
}

#[test]
fn format_gate_problem_shows_severity_segment_station_and_candidates() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(8, 501, "ev_gate.json"),
            PlanStationAction::Story,
        )],
        ..PlanInput::default()
    }));
    let problem = result.problems.first().expect("problem exists");
    let line = super::check::format_gate_problem(problem);
    assert!(line.starts_with("退回 第 1 段 Gate 第 1 站"));
    assert!(line.contains("候选："));
}

#[test]
fn hidden_item_wall_is_judged_by_neighbours() {
    let pass = check(&make_plan(PlanInput {
        stations: vec![station(hidden_target(15), PlanStationAction::Open)],
        ..PlanInput::default()
    }));
    assert!(pass.ok, "{}", reasons(&pass));
}

#[test]
fn step_event_needs_standable_own_cell() {
    let pass = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(11, 501, "ev_gate.json"),
            PlanStationAction::Talk,
        )],
        ..PlanInput::default()
    }));
    assert!(pass.ok, "{}", reasons(&pass));
    let fail = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(12, 501, "ev_gate.json"),
            PlanStationAction::Talk,
        )],
        ..PlanInput::default()
    }));
    assert!(!fail.ok);
    failure(&fail, "站不上去");
}

#[test]
fn confirm_event_needs_only_standable_neighbour() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(9, 501, "ev_gate.json"),
            PlanStationAction::Talk,
        )],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
}

#[test]
fn auto_event_needs_no_reachability_and_warns_nothing() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(13, 501, "ev_gate.json"),
            PlanStationAction::Talk,
        )],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    assert!(
        result
            .problems
            .iter()
            .all(|problem| !problem.reason.contains("站不上去")),
        "{}",
        reasons(&result)
    );
}

#[test]
fn unknown_trigger_warns_unverifiable_without_rejecting() {
    let result = check(&make_plan(PlanInput {
        stations: vec![station(
            event_target(14, 501, "ev_gate.json"),
            PlanStationAction::Talk,
        )],
        ..PlanInput::default()
    }));
    assert!(result.ok, "{}", reasons(&result));
    warning(&result, "触发方式判断不了");
}

#[test]
fn departure_purchase_checks_stock_clerk_and_reachability() {
    let prep = |buy: Vec<PlanPrepPurchase>| PlanPrep {
        jobs: Vec::new(),
        equip: PlanEquipMode::Keep,
        buy,
        rows: Vec::new(),
    };
    let pass = check(&make_plan(PlanInput {
        prep: prep(vec![PlanPrepPurchase {
            item: "测试药水".to_owned(),
            count: 2,
            shop: shop_ref(601),
            clerk: Some(npc_ref(35, 501, "entity_default.json")),
        }]),
        ..PlanInput::default()
    }));
    assert!(pass.ok, "{}", reasons(&pass));

    let missing = check(&make_plan(PlanInput {
        prep: prep(vec![PlanPrepPurchase {
            item: "测试以太".to_owned(),
            count: 1,
            shop: shop_ref(601),
            clerk: None,
        }]),
        ..PlanInput::default()
    }));
    assert!(!missing.ok);
    failure(&missing, "不卖采购项「测试以太」");

    let wrong_clerk = check(&make_plan(PlanInput {
        prep: prep(vec![PlanPrepPurchase {
            item: "测试药水".to_owned(),
            count: 1,
            shop: shop_ref(601),
            clerk: Some(npc_ref(36, 501, "entity_default.json")),
        }]),
        ..PlanInput::default()
    }));
    assert!(!wrong_clerk.ok);
    failure(&wrong_clerk, "不是商店 601 的店员");

    let unreachable = check(&make_plan(PlanInput {
        prep: prep(vec![PlanPrepPurchase {
            item: "测试药水".to_owned(),
            count: 1,
            shop: shop_ref(603),
            clerk: None,
        }]),
        ..PlanInput::default()
    }));
    assert!(!unreachable.ok);
    failure(&unreachable, "店员都够不到");
}

fn boss_plan(save_first: Option<SavePointReference>) -> PlanInput {
    PlanInput {
        bosses: vec![PlanBoss {
            target: boss_ref(901),
            heal_first: false,
            save_first,
            tables: vec![Strategy::default()],
            notes: None,
        }],
        ..PlanInput::default()
    }
}

#[test]
fn boss_save_point_checks_existence_and_step_reachability() {
    let pass = check(&make_plan(boss_plan(Some(SavePointReference {
        map_id: 501,
        cell: [0, 0],
        name: None,
    }))));
    assert!(pass.ok, "{}", reasons(&pass));

    let missing = check(&make_plan(boss_plan(Some(SavePointReference {
        map_id: 501,
        cell: [1, 2],
        name: None,
    }))));
    assert!(!missing.ok);
    failure(&missing, "没有找到");

    let wall = check(&make_plan(boss_plan(Some(SavePointReference {
        map_id: 501,
        cell: [7, 7],
        name: None,
    }))));
    assert!(!wall.ok);
    failure(&wall, "站不上去");
}

#[test]
fn non_positive_flag_condition_failure_shows_current_value_and_fix_steps() {
    let mut flagged_graph = fixture().graph.clone();
    assert!(
        flagged_graph
            .nodes
            .iter()
            .any(|node| node.entity_id == Some(2))
    );
    for node in &mut flagged_graph.nodes {
        if node.entity_id == Some(2) {
            node.availability = PathCondition::atom(Condition::Comparison {
                left: ValueOperand::State {
                    state_kind: StateKind::Flag,
                    name: "GateFlag".to_owned(),
                    index: 1,
                },
                operator: "＝".to_owned(),
                right: ValueOperand::Immediate { value: 0 },
            });
        }
    }
    let mut initial_flags = FlagState::new();
    initial_flags.insert("GateFlag[1]".to_owned(), 1);
    let result = check_with(
        &make_plan(PlanInput {
            stations: vec![station(
                event_target(2, 501, "ev_gate.json"),
                PlanStationAction::Story,
            )],
            ..PlanInput::default()
        }),
        GateOptions {
            flag_graph: Some(&flagged_graph),
            initial_flags: Some(&initial_flags),
        },
    );
    assert!(!result.ok);
    let problem = failure(&result, "不是单独缺“旗标 = 1”");
    assert!(problem.reason.contains("当前 GateFlag[1]=1"));
    assert!(problem.reason.contains("调整前置剧情站的引用或先后顺序"));
    assert!(problem.reason.contains("不要发明 do"));
}

// --- real-data tests (ported from `test/planner/gate/real-data.test.ts`) ---

struct RealFixture {
    data: Arc<GameData>,
    graph: FlagGraph,
    plan_root: PathBuf,
}

static REAL: OnceLock<Option<RealFixture>> = OnceLock::new();

fn real_fixture() -> Option<&'static RealFixture> {
    REAL.get_or_init(|| {
        let env = Env::process();
        let deps = ffpr_data::shared::deps_dir(&env);
        let plan_root = deps.join("run").join("plan-v2");
        let available = has_verified_game_export("ff5", &env)
            && plan_root.join("chapter-1").join("plan.json").is_file()
            && plan_root.join("chapter-2").join("plan.json").is_file()
            && deps
                .join("knowledge")
                .join("ff5")
                .join("files")
                .join("summary.json")
                .is_file();
        if !available {
            return None;
        }
        let data = load_game_data("ff5", &env).expect("load real FF5 game data");
        let graph = load_flag_graph("ff5", &env).expect("load real FF5 flag graph");
        Some(RealFixture {
            data,
            graph,
            plan_root,
        })
    })
    .as_ref()
}

fn plan_with(stations: Vec<PlanStation>) -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter: 2,
        goal: "真实数据核对".to_owned(),
        end_event: None,
        segments: vec![SegmentPlan {
            version: 2,
            index: 0,
            section: "Gate".to_owned(),
            goal: "真实数据核对".to_owned(),
            prep: PlanPrep {
                jobs: Vec::new(),
                equip: PlanEquipMode::Optimize,
                buy: Vec::new(),
                rows: Vec::new(),
            },
            stations,
            battle: Vec::new(),
            bosses: Vec::new(),
            turn_back: Vec::new(),
            notes: None,
            dropped: None,
        }],
        growth: Vec::new(),
        fallback: default_fallback(),
        skipped: None,
        notes: None,
    }
}

fn boss_station(group_id: i64) -> PlanStation {
    PlanStation {
        index: 0,
        target: boss_target(group_id),
        do_action: PlanStationAction::Boss,
        why: None,
        choose: None,
        until: None,
        items: None,
        optional: None,
        book: None,
    }
}

fn event_station(target: StationTarget) -> PlanStation {
    PlanStation {
        index: 0,
        target,
        do_action: PlanStationAction::Talk,
        why: None,
        choose: None,
        until: None,
        items: None,
        optional: None,
        book: None,
    }
}

fn check_real(plan: &ChapterPlan) -> GateResult {
    let real = real_fixture().expect("真实数据没有加载");
    check_plan_against_data(
        plan,
        &real.data,
        GateOptions {
            flag_graph: Some(&real.graph),
            initial_flags: None,
        },
    )
}

fn read_real_plan(chapter: i64) -> ChapterPlan {
    let real = real_fixture().expect("真实数据没有加载");
    let path = real
        .plan_root
        .join(format!("chapter-{chapter}"))
        .join("plan.json");
    let body = fs::read_to_string(&path).expect("read real plan");
    let mut plan: ChapterPlan = serde_json::from_str(&body).expect("parse real plan");
    // These old on-disk conversion fixtures used monster ids; the v2 contract now uses book ids.
    for segment in &mut plan.segments {
        for station in &mut segment.stations {
            let Some(until) = station.until.as_mut() else {
                continue;
            };
            let Some(bestiary) = until.bestiary.as_mut() else {
                continue;
            };
            let mut converted = Vec::with_capacity(bestiary.len());
            for monster_id in bestiary.iter() {
                let monster = monster_by_id(&real.data, *monster_id).value;
                let book_id = monster
                    .and_then(|monster| monster.book_id)
                    .unwrap_or_else(|| panic!("真实旧计划的怪物 {monster_id} 没有图鉴号"));
                converted.push(book_id);
            }
            *bestiary = converted;
        }
    }
    plan
}

#[test]
fn real_chapter_1_converted_plan_passes_data_gate() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    let result = check_real(&read_real_plan(1));
    assert!(
        result.ok,
        "{}",
        result
            .problems
            .iter()
            .map(|problem| problem.reason.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn real_chapter_2_converted_plan_passes_and_solid_siren_boss_uses_neighbour() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    let result = check_real(&read_real_plan(2));
    let text = result
        .problems
        .iter()
        .map(|problem| problem.reason.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(result.ok, "{text}");
    assert!(
        result
            .problems
            .iter()
            .all(|problem| !problem.reason.contains("sc_e_0030")),
        "{text}"
    );
}

#[test]
fn real_lobster_boss_group_resolves_from_encount_boss_and_condition_rejects() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    let result = check_real(&plan_with(vec![boss_station(441)]));
    let text = result
        .problems
        .iter()
        .map(|problem| problem.reason.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!result.ok);
    assert!(
        result.problems.iter().any(|problem| {
            problem.severity == GateSeverity::Reject && problem.reason.contains("sc_e_0026")
        }),
        "{text}"
    );
    assert!(
        result
            .problems
            .iter()
            .all(|problem| !problem.reason.contains("没有找到遇敌组 441")),
        "{text}"
    );
}

#[test]
fn real_missing_boss_group_gives_battle_event_candidates() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    let result = check_real(&plan_with(vec![boss_station(999)]));
    assert!(!result.ok);
    let problem = result
        .problems
        .iter()
        .find(|candidate| candidate.reason.contains("没有找到遇敌组 999"))
        .expect("missing boss problem exists");
    assert!(
        problem
            .candidates
            .iter()
            .any(|candidate| candidate.contains("(58,34)")),
        "{}",
        problem.candidates.join("\n")
    );
}

#[test]
fn real_canal_door_event_resolves_by_object_reference() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    let door = EventReference {
        map_id: 210,
        file: "ev_e_0025.json".to_owned(),
        entity_id: 4,
        name: None,
    };
    let result = check_real(&plan_with(vec![event_station(StationTarget::Event(door))]));
    let text = result
        .problems
        .iter()
        .map(|problem| problem.reason.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        result
            .problems
            .iter()
            .all(|problem| !problem.reason.contains("引用解析不了")),
        "{text}"
    );
}

#[test]
fn real_wrong_canal_door_and_magissa_object_key_reject_with_real_events() {
    let Some(_) = real_fixture() else {
        eprintln!(
            "skipping real-data tests: no verified FF5 export or missing .deps plans/knowledge"
        );
        return;
    };
    for target in [
        EventReference {
            map_id: 210,
            file: "ev_e_0025.json".to_owned(),
            entity_id: 999,
            name: Some("トルナ運河の開錠_右扉".to_owned()),
        },
        EventReference {
            map_id: 232,
            file: "ev_e_0033.json".to_owned(),
            entity_id: 999,
            name: Some("sc_e_0033:マギサと戦闘".to_owned()),
        },
    ] {
        let result = check_real(&plan_with(vec![event_station(StationTarget::Event(
            target,
        ))]));
        assert!(!result.ok);
        let problem = result
            .problems
            .iter()
            .find(|candidate| candidate.reason.contains("引用解析不了"))
            .expect("unresolved reference problem exists");
        assert!(
            problem
                .candidates
                .iter()
                .any(|candidate| candidate.contains("(17,18)") || candidate.contains("(31,12)")),
            "{}",
            problem.candidates.join("\n")
        );
    }
}
