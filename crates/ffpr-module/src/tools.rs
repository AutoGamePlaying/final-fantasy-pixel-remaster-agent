//! AGP tool descriptors for FFPR (`docs/rust-plan.md` §1 and §2).
//!
//! Names, Chinese descriptions, JSON Schema parameters, categories, side-effect flags, and
//! timeouts are mirrored verbatim from `src/host/dsh/tools.ts`, `src/host/agp/module.ts`,
//! `src/host/agp/stepper.ts`, and `src/runner/plan/guide.ts`.

use agp_game::{ToolCategory, ToolDescriptor};
use ffpr_planner::gate::clarify_preflight_text;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::cli::ExecuteMode;
use crate::planning::{GuideSectionArg, PlanningBackend, js_trim};

/// Stable version of the planning tool surface exposed to AGP (`src/host/agp/module.ts`).
pub const TOOLSET_VERSION: &str = "ffpr-planning-1";

/// Maximum JavaScript safe integer (`2^53 - 1`), matching `Number.isSafeInteger` in TS.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Names of the four model-facing planning tools, in descriptor order.
pub const PLANNING_TOOL_NAMES: [&str; 4] = [
    "read_chapter_facts",
    "read_guide",
    "submit_chapter_plan",
    "chapter_status",
];

/// One of the four model-facing planning tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanningToolName {
    ReadChapterFacts,
    ReadGuide,
    SubmitChapterPlan,
    ChapterStatus,
}

impl PlanningToolName {
    /// Parses a planning tool wire name.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "read_chapter_facts" => Some(Self::ReadChapterFacts),
            "read_guide" => Some(Self::ReadGuide),
            "submit_chapter_plan" => Some(Self::SubmitChapterPlan),
            "chapter_status" => Some(Self::ChapterStatus),
            _ => None,
        }
    }

    /// Returns the wire tool name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadChapterFacts => "read_chapter_facts",
            Self::ReadGuide => "read_guide",
            Self::SubmitChapterPlan => "submit_chapter_plan",
            Self::ChapterStatus => "chapter_status",
        }
    }
}

/// Recorded outcome of a single `submit_chapter_plan` call for session reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitAttempt {
    pub accepted: bool,
    pub chapter: Option<i64>,
}

/// Result of executing one planning tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanningToolExecution {
    pub text: String,
    pub submission: Option<SubmitAttempt>,
}

/// Default cooperative timeout for read_chapter_facts, read_guide and chapter_status.
pub const DEFAULT_TOOL_TIMEOUT_MS: u64 = 120_000;

/// Default cooperative timeout for submit_chapter_plan (gate + fake-game pre-run + save).
pub const DEFAULT_SUBMIT_TIMEOUT_MS: u64 = 300_000;

/// 45 minutes: grinding stations can take a long time in live mode.
pub const RUN_CHAPTER_STEP_TIMEOUT_MS: u64 = 2_700_000;

/// Verbatim mirror of `CHAPTER_PLAN_STRUCTURE_GUIDE` in `src/runner/plan/guide.ts`.
pub const CHAPTER_PLAN_STRUCTURE_GUIDE: &str = r#"ChapterPlan v2 结构（? 表示可选；可空数组没有内容就写 []，不要省略或写 null）：
- 章：必填 version:2、chapter:正整数、goal:非空字符串、endEvent:event 引用、segments:非空数组、growth:数组、fallback:对象；可选 notes:字符串、skipped:数组。
- 每段：必填 version:2、index:从 0 连续编号、section/goal:非空字符串、prep:对象、stations/battle/bosses/turnBack:数组；可选 notes:字符串、dropped:数组（每项必填 target、do、why）。
- 每站：必填 index:从 0 连续编号、target:引用对象、do:下表动作；可选 why:字符串、optional:布尔值、book:{section:非空字符串,index:0 以上整数}。choose/until/items 只供对应动作使用。
- prep：必填 jobs/equip/buy/rows。equip=optimize 或 keep；jobs 每项必填 member/job:非空字符串，可选 abilities:非空字符串数组；buy 每项必填 item:非空字符串、count:正整数、shop:shop 引用，可选 clerk:npc 引用；rows 每项必填 member:非空字符串、row=front 或 back。
- battle 每项：必填 maps:地图号数组（[] 表示全段）、tables:1–3 套规则表。bosses 每项：必填 target:boss 引用、healFirst:布尔值、saveFirst:savePoint 引用或 null、tables:1–3 套规则表；可选 notes:字符串。
- 规则表 Strategy：必填 version:2、roles:对象、reactions/phases/rules:数组；可选 summary:字符串。普通规则必填 who/do:非空字符串，可选 if/to/once/note/itemId/magicId；reaction 另需 on；phase 必填 name/rules，可选 when/note。phases 和 rules 不能同时非空。最小普攻表：{version:2,roles:{},reactions:[],phases:[],rules:[{who:"all",do:"攻击"}]}。
- turnBack 每项：必填 when、then=heal-and-continue。when 写「左值 比较符 数字」；左值只能是 party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名，比较符为 <=、>=、==、!=、<、>，例如 party.lowest_hp_pct < 30。它只用于回头治疗，不能写 station-error 或跳过失败站。
- growth 每项：必填 before:段下标、where:map 引用、why:非空字符串、maxMinutes:正数，另至少写 level/gil 一个正整数目标。fallback 必填 retries:0–3、skipOptional:布尔值、healBelowPct:10–60、bossLost:{levels:正整数,where:map 引用或 null,tries:0–3}。
- skipped 每项：必填 kind（bestiary、blueMagic、hidden、chest、shop、boss）、why；bestiary 另需 monsterId，blueMagic 另需 contentId，hidden/chest/shop/boss 另需对应 target；bestiary/blueMagic 可选 name。
- 引用都可带 name 供显示：map={kind,mapId}；event/npc={kind,mapId,file:不带路径的 .json 文件名,entityId}；chest={kind,mapId,flagId}；shop={kind,shopId}；boss={kind,groupId}；exit/savePoint/restorePoint={kind,mapId,cell:[x,y]}，exit 可选 toMap/toPoint；hiddenItem={kind,mapId,flagId} 或 {kind,mapId,cell:[x,y],contentId?}，flagId/cell 恰写一个。编号从事实单原样抄。

站.do 合法值、含义和 target 限制：
- story：触发剧情事件；target.kind 只能是 event；无额外必填字段。
- open：开宝箱、取隐藏道具或开事件；target.kind 只能是 chest、hiddenItem、event；无额外必填字段。
- move：移动到地图或出口；target.kind 只能是 map、exit；无额外必填字段。
- grind：在地图刷怪；target.kind 只能是 map；until 必填；至少写 bestiary、blueMagic、battles、minutes 一项；bestiary 写图鉴号 bookId。
- heal：在回复点、旅店或事件回复；target.kind 只能是 restorePoint、shop、event；无额外必填字段。
- save：在存档点或地图存档；target.kind 只能是 savePoint、map；无额外必填字段。
- talk：与 NPC 或事件交互；target.kind 只能是 npc、event；无额外必填字段。
- buy：在商店购买；target.kind 只能是 shop；items 必填且非空：[{item:非空字符串,count:正整数}]。
- choose：回答剧情选项；target.kind 只能是 npc、event；choose 必填：0 开始的选项序号或非空选项文字。
- boss：进入指定遇敌组的首领战；target.kind 只能是 boss；无额外必填字段。

最小完整示例（一段两站；编号仅示意，实际引用必须换成本章事实单里的值）：
{
  "version": 2,
  "chapter": 1,
  "goal": "完成示例剧情并取得示例宝箱",
  "endEvent": {
    "kind": "event",
    "mapId": 101,
    "file": "ev_example.json",
    "entityId": 1
  },
  "segments": [
    {
      "version": 2,
      "index": 0,
      "section": "示例段",
      "goal": "触发示例剧情，再打开示例宝箱",
      "prep": {
        "jobs": [],
        "equip": "keep",
        "buy": [],
        "rows": []
      },
      "stations": [
        {
          "index": 0,
          "target": {
            "kind": "event",
            "mapId": 101,
            "file": "ev_example.json",
            "entityId": 1
          },
          "do": "story"
        },
        {
          "index": 1,
          "target": {
            "kind": "chest",
            "mapId": 101,
            "flagId": 10
          },
          "do": "open"
        }
      ],
      "battle": [],
      "bosses": [],
      "turnBack": []
    }
  ],
  "growth": [],
  "fallback": {
    "retries": 1,
    "bossLost": {
      "levels": 1,
      "where": null,
      "tries": 1
    },
    "skipOptional": true,
    "healBelowPct": 30
  }
}"#;

fn submit_description(execute: ExecuteMode) -> String {
    let behavior = match execute {
        ExecuteMode::None => {
            "通过就原子保存为本章计划，不执行（execute=none），可以接着规划下一章。"
        }
        ExecuteMode::Sim => {
            "通过就原子保存为本章计划，章状态变成等待执行，执行器在后台用假游戏跑整章。"
        }
        ExecuteMode::Live => {
            "通过就原子保存为本章计划，章状态变成等待执行，执行器在后台用真机跑整章。"
        }
    };
    format!(
        "交一整章的计划。先按 runner/plan 做结构校验，再用游戏数据做关口（引用、可达、旗标、首领、商店和选项），最后在假游戏里预跑整章并核对章目标；有退回就列出问题和站号，不保存；{behavior}\n\n{CHAPTER_PLAN_STRUCTURE_GUIDE}"
    )
}

fn status_description(execute: ExecuteMode) -> &'static str {
    match execute {
        ExecuteMode::None => {
            "看当前章计划是否已通过、是否执行。execute=none 只保存计划，没有后台执行器，也不会连游戏主机。"
        }
        ExecuteMode::Sim | ExecuteMode::Live => {
            "看当前章进度：等待执行、执行中、阻塞、完成或异常停止，附已完成站数。执行期间只有这个工具能用。"
        }
    }
}

/// Builds the complete tool descriptor list for `tools/list` under the given execution mode.
pub fn tool_descriptors(execute: ExecuteMode) -> Vec<ToolDescriptor> {
    let mut tools = vec![
        ToolDescriptor {
            name: "read_chapter_facts".to_owned(),
            description: "取当前章（或指定章）的事实单：剧情事件、首领、怪物、地图、宝箱、隐藏道具、商店、存档点和回复点，每条都带计划能直接抄的引用键。写计划前先读它。"
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "chapter": {
                        "type": "integer",
                        "description": "第几章（1–23）；省略就取当前章。"
                    }
                },
                "additionalProperties": false
            }),
            category: ToolCategory::Data,
            side_effects: false,
            timeout_ms: Some(DEFAULT_TOOL_TIMEOUT_MS),
        },
        ToolDescriptor {
            name: "read_guide".to_owned(),
            description: "读攻略缓存里某一节的原文。section 写节号（序章是 0，正文从 1 开始）或小节标题。"
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "section": {
                        "oneOf": [
                            { "type": "string", "description": "小节标题，例如指南里的地名。" },
                            { "type": "integer", "description": "攻略节号，序章是 0。" }
                        ],
                        "description": "攻略小节标题或节号。"
                    }
                },
                "required": ["section"],
                "additionalProperties": false
            }),
            category: ToolCategory::Data,
            side_effects: false,
            timeout_ms: Some(DEFAULT_TOOL_TIMEOUT_MS),
        },
        ToolDescriptor {
            name: "submit_chapter_plan".to_owned(),
            description: submit_description(execute),
            parameters: json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "object",
                        "description": "完整的 ChapterPlan v2 JSON 对象（version、chapter、goal、segments 等）。"
                    }
                },
                "required": ["plan"],
                "additionalProperties": false
            }),
            category: ToolCategory::Plan,
            side_effects: true,
            timeout_ms: Some(DEFAULT_SUBMIT_TIMEOUT_MS),
        },
        ToolDescriptor {
            name: "chapter_status".to_owned(),
            description: status_description(execute).to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            category: ToolCategory::Status,
            side_effects: false,
            timeout_ms: Some(DEFAULT_TOOL_TIMEOUT_MS),
        },
    ];

    if execute != ExecuteMode::None {
        tools.push(ToolDescriptor {
            name: "run_chapter_step".to_owned(),
            description: "执行当前已通过章计划的下一站（由 AGP 执行阶段反复调用，不开放给模型）。"
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            category: ToolCategory::Action,
            side_effects: true,
            timeout_ms: Some(RUN_CHAPTER_STEP_TIMEOUT_MS),
        });
    }

    tools
}

fn parse_js_safe_integer(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(int) = number.as_i64() {
        return ((-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&int)).then_some(int);
    }
    let float = number.as_f64()?;
    if float.is_finite()
        && float.fract() == 0.0
        && (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&float)
    {
        Some(float as i64)
    } else {
        None
    }
}

fn chapter_argument(args: &Value) -> Result<Option<i64>, &'static str> {
    let Some(obj) = args.as_object() else {
        return Ok(None);
    };
    let Some(chapter) = obj.get("chapter") else {
        return Ok(None);
    };
    let Some(parsed) = parse_js_safe_integer(chapter).filter(|&n| n > 0) else {
        return Err("chapter 要写正整数，或者省略表示当前章。");
    };
    Ok(Some(parsed))
}

fn section_argument(args: &Value) -> Result<GuideSectionArg, &'static str> {
    let Some(obj) = args.as_object() else {
        return Err("read_guide 的参数要是对象。");
    };
    match obj.get("section") {
        Some(value @ Value::Number(_)) => {
            let Some(parsed) = parse_js_safe_integer(value).filter(|&n| n >= 0) else {
                return Err("section 写节号时要是 0 以上的整数（序章是 0）。");
            };
            Ok(GuideSectionArg::Index(parsed))
        }
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            if !trimmed.is_empty() {
                Ok(GuideSectionArg::Title(trimmed.to_owned()))
            } else {
                Err("read_guide 要写 section：小节标题，或攻略里的节号（序章是 0）。")
            }
        }
        _ => Err("read_guide 要写 section：小节标题，或攻略里的节号（序章是 0）。"),
    }
}

/// Extracts a positive chapter number from a submitted plan object or, falling back, from the
/// leading `第 N 章` prefix of `outcome_text` (matching `extractChapterNumber` in `module.ts`).
pub fn extract_chapter_number(plan: &Value, outcome_text: &str) -> Option<i64> {
    if let Some(obj) = plan.as_object()
        && let Some(chapter) = obj.get("chapter")
        && let Some(parsed) = parse_js_safe_integer(chapter).filter(|&n| n > 0)
    {
        return Some(parsed);
    }
    let rest = outcome_text.strip_prefix('第')?;
    let rest = rest.trim_start_matches(crate::planning::is_js_whitespace);
    let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len == 0 {
        return None;
    }
    let digits = &rest[..digit_len];
    let after_digits = rest[digit_len..].trim_start_matches(crate::planning::is_js_whitespace);
    if !after_digits.starts_with('章') {
        return None;
    }
    let parsed = digits.parse::<i64>().ok()?;
    (parsed > 0 && parsed <= 9_007_199_254_740_991).then_some(parsed)
}

/// Executes one of the four model-facing planning tools against `service`.
pub async fn execute_planning_tool(
    tool: PlanningToolName,
    args: &Value,
    service: &dyn PlanningBackend,
    cancel: &CancellationToken,
) -> anyhow::Result<PlanningToolExecution> {
    match tool {
        PlanningToolName::ReadChapterFacts => match chapter_argument(args) {
            Err(message) => Ok(PlanningToolExecution {
                text: message.to_owned(),
                submission: None,
            }),
            Ok(chapter) => Ok(PlanningToolExecution {
                text: service.facts(chapter, cancel).await?,
                submission: None,
            }),
        },
        PlanningToolName::ReadGuide => match section_argument(args) {
            Err(message) => Ok(PlanningToolExecution {
                text: message.to_owned(),
                submission: None,
            }),
            Ok(section) => Ok(PlanningToolExecution {
                text: service.guide(section, cancel).await?,
                submission: None,
            }),
        },
        PlanningToolName::SubmitChapterPlan => {
            let Some(plan_val) = args
                .as_object()
                .and_then(|obj| obj.get("plan"))
                .filter(|value| value.is_object())
            else {
                return Ok(PlanningToolExecution {
                    text: "submit_chapter_plan 要写 plan：完整的 ChapterPlan v2 对象。".to_owned(),
                    submission: Some(SubmitAttempt {
                        accepted: false,
                        chapter: None,
                    }),
                });
            };
            let outcome = service.submit(plan_val, cancel).await?;
            let chapter = extract_chapter_number(plan_val, &outcome.text);
            let text = if outcome.text.starts_with("章计划被退回：假游戏预跑没通过")
            {
                clarify_preflight_text(&outcome.text)
            } else {
                outcome.text
            };
            Ok(PlanningToolExecution {
                text,
                submission: Some(SubmitAttempt {
                    accepted: outcome.accepted,
                    chapter,
                }),
            })
        }
        PlanningToolName::ChapterStatus => Ok(PlanningToolExecution {
            text: service.status(cancel).await?,
            submission: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use async_trait::async_trait;
    use ffpr_data::shared::Env;
    use ffpr_planner::gate::{
        ChapterPreflight, PreflightGoalResult, PreflightGoalStatus, PreflightRequest,
        PreflightResult, PreflightSignal,
    };
    use ffpr_runner::{
        BossReference, ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChestReference,
        EventReference, ExitReference, GrindUntil, HiddenItemReference, MapReference, NpcReference,
        PLAN_STATION_ACTIONS, PlanChoose, PlanEquipMode, PlanPrep, PlanPurchase, PlanStation,
        PlanStationAction, ReferenceKind, RestorePointReference, SavePointReference, SegmentPlan,
        ShopReference, StationTarget, validate_chapter_plan,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::cli::ExecuteMode;
    use crate::gate::{ChapterGate, ChapterOwner};
    use crate::planning::{
        GuideSectionArg, HostPreflightFactory, PlanningBackend, PlanningService,
        PlanningServiceOptions, SubmitOutcome,
    };

    use super::{PLANNING_TOOL_NAMES, PlanningToolName, execute_planning_tool, tool_descriptors};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn gate_deps() -> PathBuf {
        repo_root().join("test/fixtures/planner/gate/deps")
    }

    fn guide_deps() -> PathBuf {
        repo_root().join("test/fixtures/host/dsh/guide/deps")
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-tools-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn gate_env() -> Env {
        let dir = gate_deps().to_string_lossy().into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", dir.as_str()),
            ("FFPR_GAME_EXPORT", dir.as_str()),
        ])
    }

    fn make_plan(chapter: i64) -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter,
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
                section: "测试段".to_owned(),
                goal: "测试段目标".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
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
                    },
                    PlanStation {
                        index: 1,
                        target: StationTarget::Chest(ChestReference {
                            map_id: 501,
                            flag_id: 11,
                            name: None,
                        }),
                        do_action: PlanStationAction::Open,
                        why: None,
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
            }],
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

    struct StubPreflight(PreflightResult);

    impl ChapterPreflight for StubPreflight {
        fn run<'a>(
            &'a self,
            _request: &'a PreflightRequest,
            _signal: Option<&'a dyn PreflightSignal>,
        ) -> Pin<Box<dyn Future<Output = Result<PreflightResult, String>> + Send + 'a>> {
            let result = self.0.clone();
            Box::pin(async move { Ok(result) })
        }
    }

    fn preflight_factory(result: PreflightResult) -> HostPreflightFactory {
        Arc::new(move |_| Box::new(StubPreflight(result.clone())))
    }

    fn passed_preflight() -> HostPreflightFactory {
        preflight_factory(PreflightResult {
            ok: true,
            stations: Vec::new(),
            goal: PreflightGoalResult {
                status: PreflightGoalStatus::Met,
                detail: "测试章目标已核对".to_owned(),
            },
            problems: Vec::new(),
            warnings: Vec::new(),
            timeout: false,
            duration_ms: 0,
        })
    }

    #[tokio::test]
    async fn four_planning_tools_have_chinese_descriptions_and_outputs() {
        let temp = TempDir::new("four-tools");
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::Sim,
            env: Some(gate_env()),
            plan_path: Some(temp.path.join("tools-plan.json")),
            progress_path: Some(temp.path.join("tools-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: None,
            preflight: Some(passed_preflight()),
            preflight_timeout_ms: None,
            warn: None,
        });
        let descriptors = tool_descriptors(ExecuteMode::None);
        let names: Vec<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, PLANNING_TOOL_NAMES);
        for descriptor in &descriptors {
            assert!(
                descriptor
                    .description
                    .chars()
                    .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
                "{}",
                descriptor.name
            );
        }
        let cancel = CancellationToken::new();

        let facts = execute_planning_tool(
            PlanningToolName::ReadChapterFacts,
            &json!({ "chapter": 1 }),
            &planning,
            &cancel,
        )
        .await
        .expect("facts");
        assert!(facts.text.contains("第 1 章事实单"), "{}", facts.text);

        let guide = execute_planning_tool(
            PlanningToolName::ReadGuide,
            &json!({ "section": 1 }),
            &planning,
            &cancel,
        )
        .await
        .expect("guide");
        assert!(guide.text.contains("攻略缓存不存在"), "{}", guide.text);

        let status = execute_planning_tool(
            PlanningToolName::ChapterStatus,
            &json!({}),
            &planning,
            &cancel,
        )
        .await
        .expect("status");
        assert!(
            status.text.contains("还没有提交任何章计划"),
            "{}",
            status.text
        );

        let invalid_submit = execute_planning_tool(
            PlanningToolName::SubmitChapterPlan,
            &json!({ "plan": make_plan(0) }),
            &planning,
            &cancel,
        )
        .await
        .expect("invalid submit");
        assert!(
            invalid_submit.text.contains("结构校验"),
            "{}",
            invalid_submit.text
        );

        let valid_submit = execute_planning_tool(
            PlanningToolName::SubmitChapterPlan,
            &json!({ "plan": make_plan(1) }),
            &planning,
            &cancel,
        )
        .await
        .expect("valid submit");
        assert!(
            valid_submit.text.contains("已提交，执行器将接手第 1 章"),
            "{}",
            valid_submit.text
        );
    }

    struct RecordingGuideService {
        calls: Arc<Mutex<Vec<GuideSectionArg>>>,
    }

    #[async_trait]
    impl PlanningBackend for RecordingGuideService {
        fn owner(&self) -> Option<ChapterOwner> {
            None
        }

        async fn refresh_owner(&self, _cancel: &CancellationToken) -> anyhow::Result<()> {
            Ok(())
        }

        async fn facts(
            &self,
            _chapter: Option<i64>,
            _cancel: &CancellationToken,
        ) -> anyhow::Result<String> {
            Ok(String::new())
        }

        async fn guide(
            &self,
            section: GuideSectionArg,
            _cancel: &CancellationToken,
        ) -> anyhow::Result<String> {
            let label = match &section {
                GuideSectionArg::Index(n) => n.to_string(),
                GuideSectionArg::Title(s) => s.clone(),
            };
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(section);
            Ok(format!("攻略原文：{label}"))
        }

        async fn submit(
            &self,
            _value: &Value,
            _cancel: &CancellationToken,
        ) -> anyhow::Result<SubmitOutcome> {
            Ok(SubmitOutcome {
                text: String::new(),
                accepted: true,
                problems: None,
            })
        }

        async fn status(&self, _cancel: &CancellationToken) -> anyhow::Result<String> {
            Ok(String::new())
        }
    }

    #[tokio::test]
    async fn read_guide_tool_parses_title_and_index_including_zero_and_rejects_invalid_args() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fake = RecordingGuideService {
            calls: Arc::clone(&calls),
        };
        let cancel = CancellationToken::new();

        for (args, expected) in [
            (json!({ "section": "测试港" }), "攻略原文：测试港"),
            (json!({ "section": "  测试港  " }), "攻略原文：测试港"),
            (json!({ "section": 0 }), "攻略原文：0"),
            (json!({ "section": 2 }), "攻略原文：2"),
        ] {
            let res = execute_planning_tool(PlanningToolName::ReadGuide, &args, &fake, &cancel)
                .await
                .expect("guide call");
            assert_eq!(res.text, expected);
        }
        assert_eq!(
            *calls.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                GuideSectionArg::Title("测试港".to_owned()),
                GuideSectionArg::Title("测试港".to_owned()),
                GuideSectionArg::Index(0),
                GuideSectionArg::Index(2),
            ]
        );

        let invalid_cases = [
            (json!({ "section": "" }), "read_guide 要写 section"),
            (json!({ "section": "   \t\n " }), "read_guide 要写 section"),
            (json!({ "section": -1 }), "0 以上的整数"),
            (json!({ "section": 1.5 }), "0 以上的整数"),
            (Value::Null, "参数要是对象"),
            (json!("测试港"), "参数要是对象"),
            (json!(0), "参数要是对象"),
            (json!([]), "参数要是对象"),
        ];
        for (args, expected) in invalid_cases {
            let res = execute_planning_tool(PlanningToolName::ReadGuide, &args, &fake, &cancel)
                .await
                .expect("invalid guide call");
            assert!(res.text.contains(expected), "{args} -> {}", res.text);
        }
        assert_eq!(
            calls.lock().unwrap_or_else(PoisonError::into_inner).len(),
            4
        );

        let temp = TempDir::new("guide-real-fixture");
        let env = Env::from_pairs([("FFPR_DEPS", guide_deps().to_string_lossy().into_owned())]);
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::None,
            env: Some(env),
            plan_path: Some(temp.path.join("guide-tool-plan.json")),
            progress_path: Some(temp.path.join("guide-tool-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: None,
            preflight: None,
            preflight_timeout_ms: None,
            warn: None,
        });
        let by_title = execute_planning_tool(
            PlanningToolName::ReadGuide,
            &json!({ "section": "测试港" }),
            &planning,
            &cancel,
        )
        .await
        .expect("guide title");
        assert!(by_title.text.contains("测试港正文"), "{}", by_title.text);
        let prologue = execute_planning_tool(
            PlanningToolName::ReadGuide,
            &json!({ "section": 0 }),
            &planning,
            &cancel,
        )
        .await
        .expect("guide 0");
        assert!(
            prologue.text.contains("【序章】\n测试序章"),
            "{}",
            prologue.text
        );
    }

    fn target_of_kind(kind: ReferenceKind) -> StationTarget {
        match kind {
            ReferenceKind::Map => StationTarget::Map(MapReference {
                map_id: 501,
                name: None,
            }),
            ReferenceKind::Event => StationTarget::Event(EventReference {
                map_id: 501,
                file: "ev_gate.json".to_owned(),
                entity_id: 1,
                name: None,
            }),
            ReferenceKind::Npc => StationTarget::Npc(NpcReference {
                map_id: 501,
                file: "ev_gate.json".to_owned(),
                entity_id: 1,
                name: None,
            }),
            ReferenceKind::Chest => StationTarget::Chest(ChestReference {
                map_id: 501,
                flag_id: 11,
                name: None,
            }),
            ReferenceKind::HiddenItem => StationTarget::HiddenItem(HiddenItemReference {
                map_id: 501,
                flag_id: Some(11),
                cell: None,
                content_id: None,
                name: None,
            }),
            ReferenceKind::Shop => StationTarget::Shop(ShopReference {
                shop_id: 601,
                name: None,
            }),
            ReferenceKind::Boss => StationTarget::Boss(BossReference {
                group_id: 901,
                name: None,
            }),
            ReferenceKind::Exit => StationTarget::Exit(ExitReference {
                map_id: 501,
                cell: [0, 0],
                to_map: None,
                to_point: None,
                name: None,
            }),
            ReferenceKind::SavePoint => StationTarget::SavePoint(SavePointReference {
                map_id: 501,
                cell: [0, 0],
                name: None,
            }),
            ReferenceKind::RestorePoint => StationTarget::RestorePoint(RestorePointReference {
                map_id: 501,
                cell: [0, 0],
                name: None,
            }),
        }
    }

    #[test]
    fn submit_tool_description_do_list_matches_structural_validation() {
        let descriptors = tool_descriptors(ExecuteMode::Sim);
        let description = &descriptors
            .iter()
            .find(|tool| tool.name == "submit_chapter_plan")
            .expect("submit descriptor")
            .description;
        let section = description
            .split("站.do 合法值、含义和 target 限制：\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\n最小完整示例").next())
            .expect("action guide section");
        let documented: Vec<&str> = section
            .lines()
            .filter_map(|line| line.strip_prefix("- ")?.split('：').next())
            .collect();

        let mut accepted = Vec::new();
        for guide in PLAN_STATION_ACTIONS {
            let mut candidate = make_plan(1);
            let mut station = PlanStation {
                index: 0,
                target: target_of_kind(guide.targets[0]),
                do_action: guide.action,
                why: None,
                choose: None,
                until: None,
                items: None,
                optional: None,
                book: None,
            };
            match guide.action {
                PlanStationAction::Choose => station.choose = Some(PlanChoose::Index(0)),
                PlanStationAction::Grind => {
                    station.until = Some(GrindUntil {
                        battles: Some(1),
                        ..GrindUntil::default()
                    });
                }
                PlanStationAction::Buy => {
                    station.items = Some(vec![PlanPurchase {
                        item: "测试药水".to_owned(),
                        count: 1,
                    }]);
                }
                _ => {}
            }
            candidate.segments[0].stations[0] = station;
            let value = serde_json::to_value(&candidate).expect("serialize plan");
            let validation = validate_chapter_plan(&value);
            assert!(
                validation.ok,
                "{}: {}",
                guide.action,
                validation.problems.join("\n")
            );
            accepted.push(guide.action.as_str());
        }
        assert_eq!(documented, accepted);
    }

    #[tokio::test]
    async fn preflight_fallback_rejection_adds_concrete_reason_and_sim_gap_note() {
        let temp = TempDir::new("preflight-detail");
        let detail = "假游戏不支持效果 选项数量不对（0）（脚本 sc_test 第 2 条）";
        let failed = preflight_factory(PreflightResult {
            ok: false,
            stations: Vec::new(),
            goal: PreflightGoalResult {
                status: PreflightGoalStatus::Unavailable,
                detail: "scenarioflags 没有返回 ScenarioFlag1[1]".to_owned(),
            },
            problems: vec![
                format!("第 1 段第 1 站（move map:501）：失败，{detail}"),
                "第 1 段第 1 站用了兜底「retry」：station-error".to_owned(),
                "第 1 段第 1 站用了兜底「stop」：station-error".to_owned(),
                "章目标没有核对通过（unavailable）：scenarioflags 没有返回 ScenarioFlag1[1]"
                    .to_owned(),
            ],
            warnings: Vec::new(),
            timeout: false,
            duration_ms: 1,
        });
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::Sim,
            env: Some(gate_env()),
            plan_path: Some(temp.path.join("preflight-detail-plan.json")),
            progress_path: Some(temp.path.join("preflight-detail-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: None,
            preflight: Some(failed),
            preflight_timeout_ms: None,
            warn: None,
        });
        let res = execute_planning_tool(
            PlanningToolName::SubmitChapterPlan,
            &json!({ "plan": make_plan(1) }),
            &planning,
            &CancellationToken::new(),
        )
        .await
        .expect("submit");
        assert_eq!(res.text.matches("具体原因：").count(), 2, "{}", res.text);
        assert!(
            res.text.contains(&format!("具体原因：{detail}")),
            "{}",
            res.text
        );
        assert!(
            res.text.contains("换 do、改 turnBack 或反复重试都不能绕过"),
            "{}",
            res.text
        );
        assert!(
            res.text
                .contains("收尾旗标不可读不是靠新 do 或 turnBack 能解决的"),
            "{}",
            res.text
        );
    }
}
