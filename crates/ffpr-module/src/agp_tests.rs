//! Ported AGP module, stepper execution, and real-data tests (`test/host/agp/module.test.ts`,
//! `test/host/agp/execute.test.ts`, and `test/host/agp/real-data.test.ts`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use agp_core::RunId;
use agp_game::{
    CallContext, Content, GameModule, ResourceRange, SessionReport, SessionStart, ToolCategory,
    ToolOutput, serve,
};
use anyhow::anyhow;
use async_trait::async_trait;
use ffpr_data::shared::Env;
use ffpr_data::{has_verified_game_export, load_flag_graph, load_game_data};
use ffpr_planner::gate::PreflightStartKind;
use ffpr_runner::{
    ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterPlanStore, ChapterProgressStatus,
    ChapterStationStatus, ChestReference, EventReference, PlanEquipMode, PlanPrep, PlanStation,
    PlanStationAction, SegmentPlan, StationTarget, chapter_plan_path, chapter_progress_path,
    read_chapter_progress, read_run_events, run_file,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::{
    ActiveExecuteMode, ChapterExecutionOptions, ChapterRuntime, ChapterRuntimeAssembly,
    run_chapter_execution,
};
use crate::cli::{ExecuteMode, GameKey, ResumePosition, parse_cli_args};
use crate::gate::{ChapterOwner, ChapterOwnerPhase, chapter_busy_text};
use crate::planning::{GuideSectionArg, PlanningBackend, SubmitOutcome};
use crate::preflight::{LoadPreflightStartOptions, load_preflight_start, preflight_run_file};
use crate::sim_io::{OpenSimGameOptions, open_sim_game};
use crate::stepper::{ChapterStepState, ChapterStepValue, RUN_CHAPTER_STEP_TOOL_NAME};
use crate::tools::{
    DEFAULT_SUBMIT_TIMEOUT_MS, DEFAULT_TOOL_TIMEOUT_MS, RUN_CHAPTER_STEP_TIMEOUT_MS,
    TOOLSET_VERSION,
};
use crate::{FfprModule, FfprModuleOptions, parity_dump_tools};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn gate_fixture_deps() -> PathBuf {
    repo_root().join("test/fixtures/planner/gate/deps")
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ffpr-agp-test-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let target = dst.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

fn make_deps_env(label: &str) -> (TempDir, Env) {
    let dir = TempDir::new(label);
    copy_dir_recursive(&gate_fixture_deps(), &dir.path);
    let run = dir.path.join("run");
    if run.exists() {
        fs::remove_dir_all(&run).expect("clear run dir");
    }
    let text = dir.path.to_string_lossy().into_owned();
    let env = Env::from_pairs([
        ("FFPR_DEPS", text.as_str()),
        ("FFPR_GAME_EXPORT", text.as_str()),
    ]);
    (dir, env)
}

fn event_ref(entity_id: i64) -> EventReference {
    EventReference {
        map_id: 501,
        file: "ev_gate.json".to_owned(),
        entity_id,
        name: None,
    }
}

fn make_two_segment_plan() -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter: 1,
        goal: "AGP 分步执行测试章".to_owned(),
        end_event: Some(event_ref(15)),
        segments: vec![
            SegmentPlan {
                version: 2,
                index: 0,
                section: "收集宝箱".to_owned(),
                goal: "打开两个测试宝箱".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
                        index: 0,
                        target: StationTarget::Chest(ChestReference {
                            map_id: 501,
                            flag_id: 11,
                            name: Some("药水宝箱".to_owned()),
                        }),
                        do_action: PlanStationAction::Open,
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
                            flag_id: 16,
                            name: Some("解毒宝箱".to_owned()),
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
            },
            SegmentPlan {
                version: 2,
                index: 1,
                section: "收尾剧情".to_owned(),
                goal: "触发终局剧情".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![PlanStation {
                    index: 0,
                    target: StationTarget::Event(EventReference {
                        name: Some("预跑剧情".to_owned()),
                        ..event_ref(15)
                    }),
                    do_action: PlanStationAction::Story,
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
            },
        ],
        growth: Vec::new(),
        fallback: ChapterFallback {
            retries: 0,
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

fn make_blocked_plan() -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter: 1,
        goal: "会卡住的测试章".to_owned(),
        end_event: Some(event_ref(15)),
        segments: vec![SegmentPlan {
            version: 2,
            index: 0,
            section: "缺前置旗标".to_owned(),
            goal: "尝试直接触发缺少前提的剧情".to_owned(),
            prep: PlanPrep {
                jobs: Vec::new(),
                equip: PlanEquipMode::Optimize,
                buy: Vec::new(),
                rows: Vec::new(),
            },
            stations: vec![PlanStation {
                index: 0,
                target: StationTarget::Event(event_ref(2)),
                do_action: PlanStationAction::Story,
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
                tries: 1,
            },
            skip_optional: true,
            heal_below_pct: 30.0,
        },
        skipped: None,
        notes: None,
    }
}

async fn save_approved_plan(env: &Env, plan: &ChapterPlan) {
    let cancel = CancellationToken::new();
    let path = chapter_plan_path("ff5", env);
    let mut store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
        .await
        .expect("load plan store");
    store.save(plan, &cancel).await.expect("save plan");
}

fn extract_step_value(output: &ToolOutput) -> ChapterStepValue {
    let json_val = output
        .content
        .iter()
        .find_map(|block| match block {
            Content::Json { value } => Some(value),
            Content::Text { .. } => None,
        })
        .expect("missing json content block");
    let text_val = output
        .content
        .iter()
        .find_map(|block| match block {
            Content::Text { text } => Some(text.as_str()),
            Content::Json { .. } => None,
        })
        .expect("missing text content block");
    let parsed: ChapterStepValue =
        serde_json::from_value(json_val.clone()).expect("valid ChapterStepValue");
    assert_eq!(text_val, parsed.summary);
    parsed
}

type FactsFn = Box<dyn Fn(Option<i64>) -> anyhow::Result<String> + Send + Sync>;
type GuideFn = Box<dyn Fn(GuideSectionArg) -> anyhow::Result<String> + Send + Sync>;
type SubmitFn = Box<dyn Fn(&Value) -> anyhow::Result<SubmitOutcome> + Send + Sync>;
type StatusFn = Box<dyn Fn() -> anyhow::Result<String> + Send + Sync>;

struct FakeState {
    owner: Option<ChapterOwner>,
    refresh_calls: usize,
    facts_calls: Vec<Option<i64>>,
    guide_calls: Vec<GuideSectionArg>,
    submit_calls: Vec<Value>,
    status_calls: usize,
    facts_impl: FactsFn,
    guide_impl: GuideFn,
    submit_impl: SubmitFn,
    status_impl: StatusFn,
}

struct FakePlanningService {
    state: Arc<Mutex<FakeState>>,
}

impl FakePlanningService {
    fn new() -> (Arc<Mutex<FakeState>>, Arc<Self>) {
        let state = Arc::new(Mutex::new(FakeState {
            owner: None,
            refresh_calls: 0,
            facts_calls: Vec::new(),
            guide_calls: Vec::new(),
            submit_calls: Vec::new(),
            status_calls: 0,
            facts_impl: Box::new(|chapter| Ok(format!("第 {} 章事实单文本", chapter.unwrap_or(1)))),
            guide_impl: Box::new(|section| {
                let label = match section {
                    GuideSectionArg::Index(n) => n.to_string(),
                    GuideSectionArg::Title(s) => s,
                };
                Ok(format!("攻略小节：{label}"))
            }),
            submit_impl: Box::new(|_| {
                Ok(SubmitOutcome {
                    accepted: true,
                    text: "第 1 章计划已通过并保存：未执行（execute=none，只保存不执行）。"
                        .to_owned(),
                    problems: None,
                })
            }),
            status_impl: Box::new(
                || Ok("第 1 章：计划已通过，未执行（execute=none）。".to_owned()),
            ),
        }));
        let service = Arc::new(Self {
            state: Arc::clone(&state),
        });
        (state, service)
    }
}

#[async_trait]
impl PlanningBackend for FakePlanningService {
    fn owner(&self) -> Option<ChapterOwner> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .owner
    }

    async fn refresh_owner(&self, _cancel: &CancellationToken) -> anyhow::Result<()> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .refresh_calls += 1;
        Ok(())
    }

    async fn facts(
        &self,
        chapter: Option<i64>,
        _cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.facts_calls.push(chapter);
        (state.facts_impl)(chapter)
    }

    async fn guide(
        &self,
        section: GuideSectionArg,
        _cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.guide_calls.push(section.clone());
        (state.guide_impl)(section)
    }

    async fn submit(
        &self,
        value: &Value,
        _cancel: &CancellationToken,
    ) -> anyhow::Result<SubmitOutcome> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.submit_calls.push(value.clone());
        (state.submit_impl)(value)
    }

    async fn status(&self, _cancel: &CancellationToken) -> anyhow::Result<String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.status_calls += 1;
        (state.status_impl)()
    }
}

struct RpcClient {
    writer: DuplexStream,
    reader: BufReader<DuplexStream>,
    server: tokio::task::JoinHandle<()>,
}

impl RpcClient {
    fn spawn(module: FfprModule) -> Self {
        let (client_in, server_in) = duplex(64 * 1024);
        let (server_out, client_out) = duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let _ = serve(module, server_in, server_out, CancellationToken::new()).await;
        });
        Self {
            writer: client_in,
            reader: BufReader::new(client_out),
            server,
        }
    }

    async fn send(&mut self, id: u64, method: &str, params: Value) -> Value {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let line = format!("{}\n", serde_json::to_string(&req).expect("serialize req"));
        self.writer
            .write_all(line.as_bytes())
            .await
            .expect("write request");
        self.writer.flush().await.expect("flush request");

        let mut raw = String::new();
        let bytes = self.reader.read_line(&mut raw).await.expect("read reply");
        assert!(bytes > 0, "server closed stdout before replying");
        serde_json::from_str(&raw).expect("valid json-rpc response")
    }

    async fn send_ok(&mut self, id: u64, method: &str, params: Value) -> Value {
        let reply = self.send(id, method, params).await;
        assert!(
            reply.get("result").is_some(),
            "expected success response, got: {reply}"
        );
        reply["result"].clone()
    }

    async fn init(&mut self) {
        self.send_ok(
            1,
            "initialize",
            json!({
                "protocol_version": "1.0",
                "client_name": "agp-test",
                "client_version": "0.1.0",
            }),
        )
        .await;
    }

    async fn close(self) {
        drop(self.writer);
        let _ = self.server.await;
    }
}

fn metrics_map(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

// ============================================================================
// Tests ported from test/host/agp/module.test.ts and lib.rs R0 contract
// ============================================================================

#[tokio::test]
async fn list_tools_and_info_match_contract_across_execute_modes() {
    let (_state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);

    let info = module.info();
    assert_eq!(info.game_id.as_str(), "ff5");
    assert_eq!(info.module_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.toolset_version, TOOLSET_VERSION);
    assert_eq!(info.toolset_version, "ffpr-planning-1");
    assert!(info.capabilities.launch);

    let tools = module.list_tools().await.expect("list_tools");
    assert_eq!(tools.len(), 4);
    let summary: Vec<(&str, ToolCategory, bool, Option<u64>)> = tools
        .iter()
        .map(|t| (t.name.as_str(), t.category, t.side_effects, t.timeout_ms))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "read_chapter_facts",
                ToolCategory::Data,
                false,
                Some(DEFAULT_TOOL_TIMEOUT_MS)
            ),
            (
                "read_guide",
                ToolCategory::Data,
                false,
                Some(DEFAULT_TOOL_TIMEOUT_MS)
            ),
            (
                "submit_chapter_plan",
                ToolCategory::Plan,
                true,
                Some(DEFAULT_SUBMIT_TIMEOUT_MS)
            ),
            (
                "chapter_status",
                ToolCategory::Status,
                false,
                Some(DEFAULT_TOOL_TIMEOUT_MS)
            ),
        ]
    );

    let sim = FfprModule::new(GameKey::Ff5, ExecuteMode::Sim, None, None);
    let sim_tools = sim.list_tools().await.expect("sim list_tools");
    assert_eq!(sim_tools.len(), 5);
    assert!(sim_tools[2].description.contains("假游戏跑整章"));

    let live = FfprModule::new(GameKey::Ff5, ExecuteMode::Live, None, None);
    let live_tools = live.list_tools().await.expect("live list_tools");
    assert_eq!(live_tools.len(), 5);
    assert!(live_tools[2].description.contains("真机跑整章"));

    let dump = parity_dump_tools(GameKey::Ff5, ExecuteMode::None)
        .await
        .expect("parity dump");
    assert!(dump.ends_with('\n'));
    assert!(dump.contains("\"read_chapter_facts\""));
}

#[test]
fn execute_mode_and_from_cli_validation() {
    for mode in ["none", "sim", "live"] {
        assert!(parse_cli_args(["FF5", "--execute", mode]).is_ok());
        assert!(parse_cli_args(["FF5", &format!("--execute={mode}")]).is_ok());
    }
    let bad = parse_cli_args(["ff5", "--execute", "auto"]).expect_err("auto rejected");
    assert!(bad.contains("不认识的 execute 模式") && bad.contains("none、sim、live"));
    let bad_from = parse_cli_args(["ff5", "--from", "10:9"]).expect_err("from requires execute");
    assert!(bad_from.contains("--from 只用于执行"));
    let zero_from = parse_cli_args(["ff5", "--execute", "sim", "--from", "0:1"])
        .expect_err("zero index rejected");
    assert!(zero_from.contains("从 1 开始"));
}

#[tokio::test]
async fn call_tool_maps_all_four_tools_and_rejection_has_is_error_false() {
    let (state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let ctx = CallContext::new(RunId::new());

    let facts_default = module
        .call_tool("read_chapter_facts", json!({}), &ctx)
        .await
        .expect("facts default");
    assert!(!facts_default.is_error);
    assert_eq!(
        facts_default.content,
        vec![Content::text("第 1 章事实单文本")]
    );

    let facts_ch2 = module
        .call_tool("read_chapter_facts", json!({ "chapter": 2 }), &ctx)
        .await
        .expect("facts ch2");
    assert!(!facts_ch2.is_error);
    assert_eq!(facts_ch2.content, vec![Content::text("第 2 章事实单文本")]);
    assert_eq!(
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .facts_calls,
        vec![None, Some(2)]
    );

    let guide_zero = module
        .call_tool("read_guide", json!({ "section": 0 }), &ctx)
        .await
        .expect("guide 0");
    let guide_three = module
        .call_tool("read_guide", json!({ "section": 3 }), &ctx)
        .await
        .expect("guide 3");
    assert!(!guide_zero.is_error);
    assert!(!guide_three.is_error);
    assert_eq!(
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .guide_calls,
        vec![GuideSectionArg::Index(0), GuideSectionArg::Index(3)]
    );

    let plan_payload = json!({ "version": 2, "chapter": 1, "goal": "测试目标" });
    let accepted = module
        .call_tool("submit_chapter_plan", json!({ "plan": plan_payload }), &ctx)
        .await
        .expect("submit accepted");
    assert!(!accepted.is_error);
    assert_eq!(
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .submit_calls,
        vec![plan_payload.clone()]
    );

    let rejected_reason = "章计划被退回，按下面的问题改好再交：\n- 第 1 段第 1 站引用不存在";
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(move |_| {
        Ok(SubmitOutcome {
            accepted: false,
            text: rejected_reason.to_owned(),
            problems: None,
        })
    });
    let rejected = module
        .call_tool("submit_chapter_plan", json!({ "plan": plan_payload }), &ctx)
        .await
        .expect("submit rejected");
    assert!(!rejected.is_error);
    assert_eq!(rejected.content, vec![Content::text(rejected_reason)]);

    let status = module
        .call_tool("chapter_status", json!({}), &ctx)
        .await
        .expect("status");
    assert!(!status.is_error);
    assert_eq!(
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .status_calls,
        1
    );
}

#[tokio::test]
async fn call_tool_returns_is_error_true_on_exception_and_errors_on_unknown_tool() {
    let (state, service) = FakePlanningService::new();
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .facts_impl = Box::new(|_| Err(anyhow!("缺少导出文件 summary.json")));
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let ctx = CallContext::new(RunId::new());

    let failed = module
        .call_tool("read_chapter_facts", json!({ "chapter": 1 }), &ctx)
        .await
        .expect("tool error wrapped as ToolOutput");
    assert!(failed.is_error);
    assert_eq!(
        failed.content,
        vec![Content::text("工具出错：缺少导出文件 summary.json")]
    );

    let err = module
        .call_tool("go", json!({}), &ctx)
        .await
        .expect_err("unknown tool errors");
    assert!(err.to_string().contains("未知工具"), "{err}");
}

#[tokio::test]
async fn guard_refuses_all_tools_except_chapter_status_when_chapter_is_owned() {
    let (state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let ctx = CallContext::new(RunId::new());

    for phase in [
        ChapterOwnerPhase::Waiting,
        ChapterOwnerPhase::Running,
        ChapterOwnerPhase::Blocked,
    ] {
        let owner = ChapterOwner { chapter: 2, phase };
        state.lock().unwrap_or_else(PoisonError::into_inner).owner = Some(owner);
        let expected = chapter_busy_text(owner);

        for tool_name in ["read_chapter_facts", "read_guide", "submit_chapter_plan"] {
            let refused = module
                .call_tool(tool_name, json!({ "section": 1, "plan": {} }), &ctx)
                .await
                .expect("guard returns error ToolOutput");
            assert!(refused.is_error);
            assert_eq!(refused.content, vec![Content::text(expected.clone())]);
        }

        let allowed = module
            .call_tool("chapter_status", json!({}), &ctx)
            .await
            .expect("chapter_status allowed");
        assert!(!allowed.is_error);
    }

    let state = state.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(state.facts_calls.is_empty());
    assert!(state.guide_calls.is_empty());
    assert!(state.submit_calls.is_empty());
    assert_eq!(state.status_calls, 3);
}

#[tokio::test]
async fn resources_and_session_lifecycle_record_diagnostics() {
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_sink = Arc::clone(&logs);
    let (_state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    opts.log = Some(Arc::new(move |msg: &str| {
        logs_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(msg.to_owned());
    }));
    let module = FfprModule::with_options(opts);

    assert!(
        module
            .list_resources()
            .await
            .expect("list_resources")
            .is_empty()
    );
    let resource_err = module
        .read_resource(
            "ffpr://guide/1",
            ResourceRange {
                offset: 0,
                length: 64,
            },
        )
        .await
        .expect_err("read_resource errors");
    assert!(
        resource_err.to_string().contains("没有这个资源"),
        "{resource_err}"
    );

    let run_id = RunId::new();
    let run_id_str = run_id.to_string();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start_session");
    assert_eq!(
        module.current_run_id().as_deref(),
        Some(run_id_str.as_str())
    );
    assert!(
        logs.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|line| line.contains(&run_id_str))
    );

    module.end_session().await.expect("end_session");
    assert_eq!(module.current_run_id(), None);
}

#[tokio::test]
async fn end_session_reports_no_submit_all_rejected_and_accepted_after_retries() {
    let (state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let plan_ch1 = json!({ "version": 2, "chapter": 1, "goal": "风之神殿" });

    // 1) No submit_chapter_plan calls.
    let run1 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run1,
            start_save: None,
        })
        .await
        .expect("start 1");
    module
        .call_tool(
            "read_chapter_facts",
            json!({ "chapter": 1 }),
            &CallContext::new(run1),
        )
        .await
        .expect("facts");
    let no_submit = module.end_session().await.expect("end 1");
    assert_eq!(
        no_submit,
        Some(SessionReport {
            goal_met: None,
            summary: Some("本会话未提交章计划".to_owned()),
            metrics: metrics_map(&[("submissions", 0.0), ("rejections", 0.0), ("accepted", 0.0)]),
        })
    );

    // 2) All rejected (gate rejection + invalid args).
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(|_| {
        Ok(SubmitOutcome {
            accepted: false,
            text: "章计划被退回：引用不存在".to_owned(),
            problems: None,
        })
    });
    let run2 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run2,
            start_save: None,
        })
        .await
        .expect("start 2");
    module
        .call_tool(
            "submit_chapter_plan",
            json!({ "plan": plan_ch1 }),
            &CallContext::new(run2),
        )
        .await
        .expect("submit 1");
    module
        .call_tool("submit_chapter_plan", json!({}), &CallContext::new(run2))
        .await
        .expect("submit invalid args");
    let all_rejected = module.end_session().await.expect("end 2");
    assert_eq!(
        all_rejected,
        Some(SessionReport {
            goal_met: Some(false),
            summary: Some("章计划未通过（提交 2 次，退回 2 次）".to_owned()),
            metrics: metrics_map(&[("submissions", 2.0), ("rejections", 2.0), ("accepted", 0.0)]),
        })
    );

    // 3) Rejected twice then accepted on the third attempt.
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_ref = Arc::clone(&counter);
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(move |_| {
        let idx = counter_ref.fetch_add(1, Ordering::SeqCst) + 1;
        if idx <= 2 {
            Ok(SubmitOutcome {
                accepted: false,
                text: format!("第 {idx} 次被退回"),
                problems: None,
            })
        } else {
            Ok(SubmitOutcome {
                accepted: true,
                text: "第 1 章计划已通过并保存：未执行（execute=none，只保存不执行）。".to_owned(),
                problems: None,
            })
        }
    });
    let run3 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run3,
            start_save: None,
        })
        .await
        .expect("start 3");
    for _ in 0..3 {
        module
            .call_tool(
                "submit_chapter_plan",
                json!({ "plan": plan_ch1 }),
                &CallContext::new(run3),
            )
            .await
            .expect("submit attempt");
    }
    let passed = module.end_session().await.expect("end 3");
    assert_eq!(
        passed,
        Some(SessionReport {
            goal_met: Some(true),
            summary: Some("第 1 章计划已通过并保存（提交 3 次，退回 2 次）".to_owned()),
            metrics: metrics_map(&[
                ("submissions", 3.0),
                ("rejections", 2.0),
                ("accepted", 1.0),
                ("accepted_chapter", 1.0),
            ]),
        })
    );
}

#[tokio::test]
async fn second_start_session_resets_submission_stats_and_chapter() {
    let (state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);

    let run1 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run1,
            start_save: None,
        })
        .await
        .expect("start 1");
    module
        .call_tool(
            "submit_chapter_plan",
            json!({ "plan": { "version": 2, "chapter": 2, "goal": "托纳运河" } }),
            &CallContext::new(run1),
        )
        .await
        .expect("submit");
    let first = module.end_session().await.expect("end 1").expect("report");
    assert_eq!(first.goal_met, Some(true));
    assert_eq!(first.metrics.get("accepted_chapter"), Some(&2.0));

    module
        .start_session(SessionStart {
            run_id: RunId::new(),
            start_save: None,
        })
        .await
        .expect("start 2");
    let second = module.end_session().await.expect("end 2").expect("report");
    assert_eq!(second.goal_met, None);
    assert_eq!(second.summary.as_deref(), Some("本会话未提交章计划"));
    assert!(!second.metrics.contains_key("accepted_chapter"));

    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(|_| {
        Ok(SubmitOutcome {
            accepted: false,
            text: "退回".to_owned(),
            problems: None,
        })
    });
    let run3 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run3,
            start_save: None,
        })
        .await
        .expect("start 3");
    module
        .call_tool(
            "submit_chapter_plan",
            json!({ "plan": { "version": 2, "chapter": 3, "goal": "沉船" } }),
            &CallContext::new(run3),
        )
        .await
        .expect("submit 3");
    module
        .start_session(SessionStart {
            run_id: RunId::new(),
            start_save: None,
        })
        .await
        .expect("start 4");
    let after_restart = module.end_session().await.expect("end 4").expect("report");
    assert_eq!(after_restart.goal_met, None);
    assert_eq!(
        after_restart.metrics,
        metrics_map(&[("submissions", 0.0), ("rejections", 0.0), ("accepted", 0.0)])
    );
}

#[tokio::test]
async fn jsonrpc_stdio_roundtrip_returns_valid_session_end_report() {
    let (_state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let mut client = RpcClient::spawn(module);
    client.init().await;

    let run_id = RunId::new().to_string();
    client
        .send_ok(
            2,
            "session/start",
            json!({ "session": { "run_id": run_id, "start_save": null } }),
        )
        .await;
    client
        .send_ok(
            3,
            "tools/call",
            json!({
                "name": "submit_chapter_plan",
                "args": { "plan": { "version": 2, "chapter": 1, "goal": "风之神殿" } },
                "run_id": run_id,
            }),
        )
        .await;
    let ended = client.send_ok(4, "session/end", json!({})).await;
    let report: SessionReport =
        serde_json::from_value(ended["report"].clone()).expect("valid SessionReport");
    assert_eq!(report.goal_met, Some(true));
    assert_eq!(
        report.summary.as_deref(),
        Some("第 1 章计划已通过并保存（提交 1 次，退回 0 次）")
    );
    assert_eq!(
        report.metrics,
        metrics_map(&[
            ("submissions", 1.0),
            ("rejections", 0.0),
            ("accepted", 1.0),
            ("accepted_chapter", 1.0),
        ])
    );
    client.close().await;
}

// ============================================================================
// Tests ported from test/host/agp/execute.test.ts
// ============================================================================

#[tokio::test]
async fn execute_none_hides_step_tool_while_sim_and_live_expose_and_validate_args() {
    let (_dir, env) = make_deps_env("exec-modes");

    let mut none_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::None);
    none_opts.env = Some(env.clone());
    let mut none_rpc = RpcClient::spawn(FfprModule::with_options(none_opts));
    none_rpc.init().await;
    let none_list = none_rpc.send_ok(2, "tools/list", json!({})).await;
    assert!(
        !none_list["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .any(|tool| tool["name"] == RUN_CHAPTER_STEP_TOOL_NAME)
    );
    let unknown_reply = none_rpc
        .send(
            3,
            "tools/call",
            json!({
                "name": RUN_CHAPTER_STEP_TOOL_NAME,
                "args": {},
                "run_id": RunId::new().to_string(),
            }),
        )
        .await;
    assert!(unknown_reply.get("error").is_some(), "{unknown_reply}");
    none_rpc.close().await;

    for mode in [ExecuteMode::Sim, ExecuteMode::Live] {
        let mut opts = FfprModuleOptions::new(GameKey::Ff5, mode);
        opts.env = Some(env.clone());
        let module = FfprModule::with_options(opts);
        let mut rpc = RpcClient::spawn(module.clone());
        rpc.init().await;
        let listed = rpc.send_ok(2, "tools/list", json!({})).await;
        let step_tool = listed["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .find(|tool| tool["name"] == RUN_CHAPTER_STEP_TOOL_NAME)
            .expect("run_chapter_step descriptor present");
        assert_eq!(step_tool["category"], "action");
        assert_eq!(step_tool["side_effects"], true);
        assert_eq!(step_tool["timeout_ms"], RUN_CHAPTER_STEP_TIMEOUT_MS);
        assert_eq!(
            step_tool["parameters"],
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            })
        );

        let bad_args = rpc
            .send(
                3,
                "tools/call",
                json!({
                    "name": RUN_CHAPTER_STEP_TOOL_NAME,
                    "args": { "extra": 1 },
                    "run_id": RunId::new().to_string(),
                }),
            )
            .await;
        assert!(bad_args.get("error").is_some(), "{bad_args}");
        rpc.close().await;
        module.dispose().await;
    }
}

#[tokio::test]
async fn run_chapter_step_without_plan_returns_blocked_and_reports_blocked_one() {
    let (_dir, env) = make_deps_env("no-plan");
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env);
    let module = FfprModule::with_options(opts);
    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start_session");

    let output = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_id),
        )
        .await
        .expect("step");
    assert!(!output.is_error);
    let value = extract_step_value(&output);
    assert_eq!(value.state, ChapterStepState::Blocked);
    assert_eq!(value.summary, "没有通过检查的计划");
    assert_eq!(value.reason.as_deref(), Some("没有通过检查的计划"));
    assert_eq!(value.segment, None);
    assert_eq!(value.station, None);

    let report = module
        .end_session()
        .await
        .expect("end_session")
        .expect("report");
    assert_eq!(
        report,
        SessionReport {
            goal_met: Some(false),
            summary: Some("没有通过检查的计划".to_owned()),
            metrics: metrics_map(&[
                ("submissions", 0.0),
                ("rejections", 0.0),
                ("accepted", 0.0),
                ("stations_done", 0.0),
                ("stations_total", 0.0),
                ("segments_done", 0.0),
                ("blocked", 1.0),
            ]),
        }
    );
    module.dispose().await;
}

#[tokio::test]
async fn two_segment_plan_runs_station_by_station_to_done_and_repeats_terminal() {
    let (_dir, env) = make_deps_env("full-sim");
    let plan = make_two_segment_plan();
    save_approved_plan(&env, &plan).await;

    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env.clone());
    let module = FfprModule::with_options(opts);
    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start");

    let step1 = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_id),
        )
        .await
        .expect("step 1");
    assert!(!step1.is_error);
    let v1 = extract_step_value(&step1);
    assert_eq!(v1.state, ChapterStepState::Running);
    assert_eq!(v1.segment, Some(0));
    assert_eq!(v1.station, Some(0));
    assert_eq!(v1.status, "done");
    assert!(!v1.note.is_empty());

    let step2 = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_id),
        )
        .await
        .expect("step 2");
    assert!(!step2.is_error);
    let v2 = extract_step_value(&step2);
    assert_eq!(v2.state, ChapterStepState::Running);
    assert_eq!(v2.segment, Some(0));
    assert_eq!(v2.station, Some(1));
    assert_eq!(v2.status, "done");

    let step3 = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_id),
        )
        .await
        .expect("step 3");
    assert!(!step3.is_error);
    let v3 = extract_step_value(&step3);
    assert_eq!(v3.state, ChapterStepState::Done);
    assert_eq!(v3.segment, Some(1));
    assert_eq!(v3.station, Some(0));
    assert_eq!(v3.status, "done");
    assert!(v3.summary.contains("已完成"), "{}", v3.summary);

    let repeat = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_id),
        )
        .await
        .expect("repeat");
    assert!(!repeat.is_error);
    assert_eq!(extract_step_value(&repeat), v3);

    let report = module.end_session().await.expect("end").expect("report");
    assert_eq!(report.goal_met, Some(true));
    assert_eq!(
        report.metrics,
        metrics_map(&[
            ("submissions", 0.0),
            ("rejections", 0.0),
            ("accepted", 0.0),
            ("stations_done", 3.0),
            ("stations_total", 3.0),
            ("segments_done", 2.0),
            ("blocked", 0.0),
        ])
    );

    // Sim mode writes preflight log (not live run log) and refreshes chapter end snapshot.
    assert!(
        !read_run_events(&preflight_run_file("ff5", &env))
            .await
            .expect("read preflight log")
            .is_empty()
    );
    assert!(
        read_run_events(&run_file("ff5", &env))
            .await
            .expect("read live log")
            .is_empty()
    );
    let data = load_game_data("ff5", &env).expect("load fixture data");
    let next_start = load_preflight_start(LoadPreflightStartOptions {
        game: "ff5".to_owned(),
        chapter: 2,
        data,
        env: Some(env),
        signal: None,
    })
    .await
    .expect("chapter 2 start from snapshot");
    assert_eq!(next_start.kind, PreflightStartKind::Snapshot);
    module.dispose().await;
}

#[tokio::test]
async fn from_reruns_selected_station_even_when_chapter_progress_is_done() {
    let (_dir, env) = make_deps_env("from-rerun");
    save_approved_plan(&env, &make_two_segment_plan()).await;

    // 1) Run chapter to done.
    let mut first_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    first_opts.env = Some(env.clone());
    let first = FfprModule::with_options(first_opts);
    let run1 = RunId::new();
    first
        .start_session(SessionStart {
            run_id: run1,
            start_save: None,
        })
        .await
        .expect("start 1");
    let mut state = ChapterStepState::Running;
    for _ in 0..10 {
        let out = first
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run1),
            )
            .await
            .expect("step");
        state = extract_step_value(&out).state;
        if state != ChapterStepState::Running {
            break;
        }
    }
    assert_eq!(state, ChapterStepState::Done);
    first.end_session().await.expect("end 1");
    first.dispose().await;

    // 2) Without `from`, a finished chapter immediately returns done with station = null.
    let mut plain_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    plain_opts.env = Some(env.clone());
    let plain = FfprModule::with_options(plain_opts);
    let run2 = RunId::new();
    plain
        .start_session(SessionStart {
            run_id: run2,
            start_save: None,
        })
        .await
        .expect("start 2");
    let finished = extract_step_value(
        &plain
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run2),
            )
            .await
            .expect("plain step"),
    );
    assert_eq!(finished.state, ChapterStepState::Done);
    assert_eq!(finished.station, None);
    plain.end_session().await.expect("end 2");
    plain.dispose().await;

    // 3) With `from` = (1, 0), the final station runs again.
    let mut again_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    again_opts.env = Some(env);
    again_opts.from = Some(ResumePosition {
        segment: 1,
        station: 0,
    });
    let again = FfprModule::with_options(again_opts);
    let run3 = RunId::new();
    again
        .start_session(SessionStart {
            run_id: run3,
            start_save: None,
        })
        .await
        .expect("start 3");
    let rerun = extract_step_value(
        &again
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run3),
            )
            .await
            .expect("rerun step"),
    );
    assert_eq!(rerun.state, ChapterStepState::Done);
    assert_eq!(rerun.segment, Some(1));
    assert_eq!(rerun.station, Some(0));
    assert_eq!(rerun.status, "done");
    again.end_session().await.expect("end 3");
    again.dispose().await;
}

#[tokio::test]
async fn mid_run_end_session_resumes_across_same_and_new_module_instances() {
    let (_dir, env) = make_deps_env("mid-resume");
    save_approved_plan(&env, &make_two_segment_plan()).await;

    let mut opts1 = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts1.env = Some(env.clone());
    let mod1 = FfprModule::with_options(opts1);

    // Session 1: run only (0, 0), then end session.
    let run1 = RunId::new();
    mod1.start_session(SessionStart {
        run_id: run1,
        start_save: None,
    })
    .await
    .expect("start 1");
    let s1 = extract_step_value(
        &mod1
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run1),
            )
            .await
            .expect("s1"),
    );
    assert_eq!(s1.state, ChapterStepState::Running);
    assert_eq!(s1.segment, Some(0));
    assert_eq!(s1.station, Some(0));

    let end1 = mod1.end_session().await.expect("end 1").expect("report 1");
    assert_eq!(end1.goal_met, Some(false));
    assert_eq!(
        end1.metrics,
        metrics_map(&[
            ("submissions", 0.0),
            ("rejections", 0.0),
            ("accepted", 0.0),
            ("stations_done", 1.0),
            ("stations_total", 3.0),
            ("segments_done", 0.0),
            ("blocked", 0.0),
        ])
    );

    let mid = read_chapter_progress(
        "ff5",
        Some(&chapter_progress_path("ff5", &env)),
        &CancellationToken::new(),
    )
    .await
    .expect("read mid progress")
    .expect("progress written");
    assert_eq!(mid.status, ChapterProgressStatus::Aborted);
    assert_eq!(
        mid.segments[0].stations[0].status,
        ChapterStationStatus::Done
    );
    assert_eq!(
        mid.segments[0].stations[1].status,
        ChapterStationStatus::Pending
    );
    assert_eq!(
        mid.segments[1].stations[0].status,
        ChapterStationStatus::Pending
    );

    // Session 2 on same module instance: resumes from (0, 1).
    let run2 = RunId::new();
    mod1.start_session(SessionStart {
        run_id: run2,
        start_save: None,
    })
    .await
    .expect("start 2");
    let s2 = extract_step_value(
        &mod1
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run2),
            )
            .await
            .expect("s2"),
    );
    assert_eq!(s2.state, ChapterStepState::Running);
    assert_eq!(s2.segment, Some(0));
    assert_eq!(s2.station, Some(1));
    let end2 = mod1.end_session().await.expect("end 2").expect("report 2");
    assert_eq!(end2.goal_met, Some(false));
    assert_eq!(end2.metrics.get("stations_done"), Some(&2.0));
    assert_eq!(end2.metrics.get("segments_done"), Some(&1.0));
    assert_eq!(end2.metrics.get("blocked"), Some(&0.0));
    mod1.dispose().await;

    // Session 3 on brand new module instance: resumes from (1, 0) and completes.
    let mut opts2 = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts2.env = Some(env);
    let mod2 = FfprModule::with_options(opts2);
    let run3 = RunId::new();
    mod2.start_session(SessionStart {
        run_id: run3,
        start_save: None,
    })
    .await
    .expect("start 3");
    let s3 = extract_step_value(
        &mod2
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run3),
            )
            .await
            .expect("s3"),
    );
    assert_eq!(s3.state, ChapterStepState::Done);
    assert_eq!(s3.segment, Some(1));
    assert_eq!(s3.station, Some(0));
    let end3 = mod2.end_session().await.expect("end 3").expect("report 3");
    assert_eq!(end3.goal_met, Some(true));
    assert_eq!(
        end3.metrics,
        metrics_map(&[
            ("submissions", 0.0),
            ("rejections", 0.0),
            ("accepted", 0.0),
            ("stations_done", 3.0),
            ("stations_total", 3.0),
            ("segments_done", 2.0),
            ("blocked", 0.0),
        ])
    );
    mod2.dispose().await;
}

#[tokio::test]
async fn blocked_station_has_is_error_false_and_unexpected_error_has_is_error_true() {
    let (_dir, env) = make_deps_env("blocked-and-failed");
    save_approved_plan(&env, &make_blocked_plan()).await;

    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env.clone());
    let module = FfprModule::with_options(opts);
    let run1 = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run1,
            start_save: None,
        })
        .await
        .expect("start 1");

    let blocked_out = module
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run1),
        )
        .await
        .expect("blocked step");
    assert!(!blocked_out.is_error);
    let blocked_val = extract_step_value(&blocked_out);
    assert_eq!(blocked_val.state, ChapterStepState::Blocked);
    assert_eq!(blocked_val.segment, Some(0));
    assert_eq!(blocked_val.station, Some(0));
    let reason = blocked_val.reason.as_deref().unwrap_or("");
    assert!(!reason.is_empty());
    assert!(
        reason.contains("剧情接") || reason.contains("事件"),
        "{reason}"
    );

    let end_blocked = module.end_session().await.expect("end 1").expect("report");
    assert_eq!(end_blocked.goal_met, Some(false));
    assert_eq!(end_blocked.metrics.get("blocked"), Some(&1.0));

    // Second session without calling run_chapter_step keeps planning-only report.
    module
        .start_session(SessionStart {
            run_id: RunId::new(),
            start_save: None,
        })
        .await
        .expect("start 2");
    let end_planning_only = module.end_session().await.expect("end 2").expect("report");
    assert_eq!(
        end_planning_only,
        SessionReport {
            goal_met: None,
            summary: Some("本会话未提交章计划".to_owned()),
            metrics: metrics_map(&[("submissions", 0.0), ("rejections", 0.0), ("accepted", 0.0)]),
        }
    );
    module.dispose().await;

    // Unexpected exception sets is_error = true and state = "failed".
    let mut err_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    err_opts.env = Some(env);
    err_opts.runtime = Some(Arc::new(|_| {
        Box::pin(async { Err(anyhow!("模拟装配崩溃")) })
    }));
    let err_mod = FfprModule::with_options(err_opts);
    let run_err = RunId::new();
    err_mod
        .start_session(SessionStart {
            run_id: run_err,
            start_save: None,
        })
        .await
        .expect("start err");
    let failed_out = err_mod
        .call_tool(
            RUN_CHAPTER_STEP_TOOL_NAME,
            json!({}),
            &CallContext::new(run_err),
        )
        .await
        .expect("failed step");
    assert!(failed_out.is_error);
    let failed_val = extract_step_value(&failed_out);
    assert_eq!(failed_val.state, ChapterStepState::Failed);
    assert!(
        failed_val
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("模拟装配崩溃")
    );
    let end_failed = err_mod
        .end_session()
        .await
        .expect("end err")
        .expect("report");
    assert_eq!(end_failed.goal_met, Some(false));
    assert_eq!(end_failed.metrics.get("blocked"), Some(&0.0));
    err_mod.dispose().await;
}

#[tokio::test]
async fn execute_live_selects_live_assembly_and_never_calls_sim_assembly() {
    let (_dir, env) = make_deps_env("live-assembly");
    save_approved_plan(&env, &make_two_segment_plan()).await;

    let data = load_game_data("ff5", &env).expect("load data");
    let graph = load_flag_graph("ff5", &env).expect("load graph");
    let sim_count = Arc::new(AtomicUsize::new(0));
    let live_count = Arc::new(AtomicUsize::new(0));
    let sim_counter = Arc::clone(&sim_count);
    let live_counter = Arc::clone(&live_count);
    let live_env = env.clone();

    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Live);
    opts.env = Some(env.clone());
    opts.assembly = Some(ChapterRuntimeAssembly {
        sim: Arc::new(move |_| {
            sim_counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err(anyhow!("live 模式不该调 sim 组装")) })
        }),
        live: Arc::new(move |ctx| {
            live_counter.fetch_add(1, Ordering::SeqCst);
            let data = Arc::clone(&data);
            let graph = graph.clone();
            let env = live_env.clone();
            let signal = ctx.signal.clone();
            Box::pin(async move {
                let opened = open_sim_game(OpenSimGameOptions {
                    game: "ff5".to_owned(),
                    data: Arc::clone(&data),
                    graph: Some(graph.clone()),
                    signal: Some(signal),
                    state: None,
                    start: None,
                    encounters: Some(0.0),
                    milliseconds_per_cell: None,
                    seed: None,
                    env: Some(env),
                })
                .await?;
                Ok(ChapterRuntime {
                    io: Arc::new(opened.io),
                    data,
                    graph: Some(graph),
                    state: None,
                    bridge_link: None,
                })
            })
        }),
    });
    let module = FfprModule::with_options(opts);
    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start");

    let mut state = ChapterStepState::Running;
    while state == ChapterStepState::Running {
        let out = module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_id),
            )
            .await
            .expect("step");
        state = extract_step_value(&out).state;
    }
    assert_eq!(state, ChapterStepState::Done);
    assert_eq!(live_count.load(Ordering::SeqCst), 1);
    assert_eq!(sim_count.load(Ordering::SeqCst), 0);
    assert!(
        !read_run_events(&run_file("ff5", &env))
            .await
            .expect("read live log")
            .is_empty()
    );
    module.dispose().await;
}

#[tokio::test]
async fn same_session_submit_then_execute_preserves_both_planning_and_execution_metrics() {
    let (_dir, env) = make_deps_env("plan-then-exec");
    let plan = make_two_segment_plan();
    save_approved_plan(&env, &plan).await;

    let (state, service) = FakePlanningService::new();
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(|_| {
        Ok(SubmitOutcome {
            accepted: true,
            text: "已提交，执行器将接手第 1 章（execute=sim，假游戏）。".to_owned(),
            problems: None,
        })
    });
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);
    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start");

    let submit_out = module
        .call_tool(
            "submit_chapter_plan",
            json!({ "plan": plan }),
            &CallContext::new(run_id),
        )
        .await
        .expect("submit");
    assert!(!submit_out.is_error);

    let mut step_state = ChapterStepState::Running;
    while step_state == ChapterStepState::Running {
        let out = module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_id),
            )
            .await
            .expect("step");
        step_state = extract_step_value(&out).state;
    }
    assert_eq!(step_state, ChapterStepState::Done);

    let report = module.end_session().await.expect("end").expect("report");
    assert_eq!(report.goal_met, Some(true));
    assert_eq!(
        report.metrics,
        metrics_map(&[
            ("submissions", 1.0),
            ("rejections", 0.0),
            ("accepted", 1.0),
            ("accepted_chapter", 1.0),
            ("stations_done", 3.0),
            ("stations_total", 3.0),
            ("segments_done", 2.0),
            ("blocked", 0.0),
        ])
    );
    module.dispose().await;
}

#[tokio::test]
async fn session_report_marks_stale_completed_chapter_as_not_met_without_new_plan() {
    let (_dir, env) = make_deps_env("stale-done-no-new-plan");
    save_approved_plan(&env, &make_two_segment_plan()).await;

    // Seed an already-completed chapter from an earlier session.
    let mut seed_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    seed_opts.env = Some(env.clone());
    let seed = FfprModule::with_options(seed_opts);
    let seed_run = RunId::new();
    seed.start_session(SessionStart {
        run_id: seed_run,
        start_save: None,
    })
    .await
    .expect("start seed");
    let mut seed_state = ChapterStepState::Running;
    while seed_state == ChapterStepState::Running {
        let out = seed
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(seed_run),
            )
            .await
            .expect("seed step");
        seed_state = extract_step_value(&out).state;
    }
    assert_eq!(seed_state, ChapterStepState::Done);
    seed.end_session().await.expect("end seed");
    seed.dispose().await;

    // Next session: planning tries twice and fails both times, then execution sees the prior done
    // chapter without executing any station.
    let (fake_state, service) = FakePlanningService::new();
    fake_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(|_| {
        Ok(SubmitOutcome {
            accepted: false,
            text: "章计划被退回：缺少终局事件".to_owned(),
            problems: None,
        })
    });
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);

    let run_rejected = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run_rejected,
            start_save: None,
        })
        .await
        .expect("start rejected session");
    for _ in 0..2 {
        let out = module
            .call_tool(
                "submit_chapter_plan",
                json!({ "plan": { "version": 2, "chapter": 2, "goal": "下一章" } }),
                &CallContext::new(run_rejected),
            )
            .await
            .expect("rejected submit");
        assert!(!out.is_error);
    }
    let step_val = extract_step_value(
        &module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_rejected),
            )
            .await
            .expect("stale step"),
    );
    assert_eq!(step_val.state, ChapterStepState::Done);
    assert_eq!(step_val.station, None);

    let rejected_report = module
        .end_session()
        .await
        .expect("end rejected session")
        .expect("report");
    assert_eq!(rejected_report.goal_met, Some(false));
    assert_eq!(
        rejected_report.summary.as_deref(),
        Some(
            "本轮没有通过的新章计划（提交 2 次，退回 2 次）；第 1 章此前已完成，执行器没有可执行的站"
        )
    );
    assert_eq!(
        rejected_report.metrics,
        metrics_map(&[
            ("submissions", 2.0),
            ("rejections", 2.0),
            ("accepted", 0.0),
            ("stations_done", 3.0),
            ("stations_total", 3.0),
            ("segments_done", 2.0),
            ("blocked", 0.0),
        ])
    );

    // Same module, another session with zero submissions and zero executed stations.
    let run_no_submit = RunId::new();
    module
        .start_session(SessionStart {
            run_id: run_no_submit,
            start_save: None,
        })
        .await
        .expect("start no-submit session");
    let no_submit_step = extract_step_value(
        &module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_no_submit),
            )
            .await
            .expect("no-submit stale step"),
    );
    assert_eq!(no_submit_step.state, ChapterStepState::Done);
    assert_eq!(no_submit_step.station, None);

    let no_submit_report = module
        .end_session()
        .await
        .expect("end no-submit session")
        .expect("report");
    assert_eq!(no_submit_report.goal_met, Some(false));
    assert_eq!(
        no_submit_report.summary.as_deref(),
        Some("本轮未提交新章计划；第 1 章此前已完成，执行器没有可执行的站")
    );
    module.dispose().await;
}

#[tokio::test]
async fn session_report_marks_goal_met_when_session_accepts_and_executes_plan() {
    let (_dir, env) = make_deps_env("accept-and-exec-report");
    let plan = make_two_segment_plan();
    save_approved_plan(&env, &plan).await;

    let (fake_state, service) = FakePlanningService::new();
    fake_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .submit_impl = Box::new(|_| {
        Ok(SubmitOutcome {
            accepted: true,
            text: "第 1 章计划已通过并保存。".to_owned(),
            problems: None,
        })
    });
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(env);
    opts.service = Some(service);
    let module = FfprModule::with_options(opts);

    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start");
    let submit_out = module
        .call_tool(
            "submit_chapter_plan",
            json!({ "plan": plan }),
            &CallContext::new(run_id),
        )
        .await
        .expect("submit");
    assert!(!submit_out.is_error);

    let mut step_state = ChapterStepState::Running;
    while step_state == ChapterStepState::Running {
        let out = module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_id),
            )
            .await
            .expect("step");
        step_state = extract_step_value(&out).state;
    }
    assert_eq!(step_state, ChapterStepState::Done);

    let report = module.end_session().await.expect("end").expect("report");
    assert_eq!(report.goal_met, Some(true));
    assert_eq!(
        report.summary.as_deref(),
        Some("第 1 章执行完成（3/3 站，2 段）")
    );
    module.dispose().await;
}

#[tokio::test]
async fn session_report_marks_goal_met_when_resuming_unfinished_plan_without_submission() {
    let (_dir, env) = make_deps_env("resume-unfinished-report");
    save_approved_plan(&env, &make_two_segment_plan()).await;

    // Session 1 executes only the first station and ends, leaving the chapter unfinished.
    let mut first_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    first_opts.env = Some(env.clone());
    let first = FfprModule::with_options(first_opts);
    let run1 = RunId::new();
    first
        .start_session(SessionStart {
            run_id: run1,
            start_save: None,
        })
        .await
        .expect("start 1");
    let first_step = extract_step_value(
        &first
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run1),
            )
            .await
            .expect("step 1"),
    );
    assert_eq!(first_step.state, ChapterStepState::Running);
    first.end_session().await.expect("end 1");
    first.dispose().await;

    // Session 2 submits no plan and resumes the remaining stations to completion.
    let mut second_opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    second_opts.env = Some(env);
    let second = FfprModule::with_options(second_opts);
    let run2 = RunId::new();
    second
        .start_session(SessionStart {
            run_id: run2,
            start_save: None,
        })
        .await
        .expect("start 2");
    let mut step_state = ChapterStepState::Running;
    while step_state == ChapterStepState::Running {
        let out = second
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run2),
            )
            .await
            .expect("resume step");
        step_state = extract_step_value(&out).state;
    }
    assert_eq!(step_state, ChapterStepState::Done);

    let report = second.end_session().await.expect("end 2").expect("report");
    assert_eq!(report.goal_met, Some(true));
    assert_eq!(
        report.summary.as_deref(),
        Some("第 1 章执行完成（3/3 站，2 段）")
    );
    second.dispose().await;
}

// ============================================================================
// Real-data tests ported from test/host/agp/real-data.test.ts (skipped without FFPR_DEPS)
// ============================================================================

#[cfg(unix)]
fn make_isolated_real_deps(source_deps: &Path, label: &str) -> TempDir {
    let dir = TempDir::new(label);
    for name in ["ff5", "knowledge", "sim", "profiles"] {
        let source = source_deps.join(name);
        if source.exists() {
            let real = fs::canonicalize(&source).expect("canonicalize real deps entry");
            std::os::unix::fs::symlink(real, dir.path.join(name)).expect("symlink real deps");
        }
    }
    fs::create_dir_all(dir.path.join("run")).expect("create run dir");
    dir
}

#[tokio::test]
async fn real_data_agp_module_initializes_lists_tools_and_reads_ch1_facts() {
    let process_env = Env::process();
    let Some(deps_raw) = process_env.get("FFPR_DEPS") else {
        eprintln!(
            "skipping real_data_agp_module_initializes_lists_tools_and_reads_ch1_facts: FFPR_DEPS not set"
        );
        return;
    };
    let deps_path = PathBuf::from(deps_raw);
    if !has_verified_game_export("ff5", &process_env)
        || !deps_path.join("knowledge/ff5/files/summary.json").exists()
    {
        eprintln!(
            "skipping real_data_agp_module_initializes_lists_tools_and_reads_ch1_facts: missing FF5 export or knowledge"
        );
        return;
    }

    let module = FfprModule::new(GameKey::Ff5, ExecuteMode::None, Some(deps_path), None);
    let mut rpc = RpcClient::spawn(module.clone());
    let init = rpc
        .send_ok(
            1,
            "initialize",
            json!({
                "protocol_version": "1.0",
                "client_name": "agp-real-test",
                "client_version": "0.1.0",
            }),
        )
        .await;
    assert_eq!(init["info"]["game_id"], "ff5");
    assert_eq!(init["info"]["toolset_version"], "ffpr-planning-1");

    let listed = rpc.send_ok(2, "tools/list", json!({})).await;
    let names: Vec<&str> = listed["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "read_chapter_facts",
            "read_guide",
            "submit_chapter_plan",
            "chapter_status",
        ]
    );

    let called = rpc
        .send_ok(
            3,
            "tools/call",
            json!({
                "name": "read_chapter_facts",
                "args": { "chapter": 1 },
                "run_id": RunId::new().to_string(),
            }),
        )
        .await;
    assert_eq!(called["output"]["is_error"], false, "{called}");
    let fact_text = called["output"]["content"][0]["text"]
        .as_str()
        .expect("fact text");
    assert!(!fact_text.trim().is_empty());
    assert!(fact_text.contains("第 1 章事实单"));

    rpc.close().await;
    module.dispose().await;
}

#[cfg(unix)]
#[tokio::test]
async fn real_data_agp_sim_step_execution_matches_chapter_execution_per_station() {
    let process_env = Env::process();
    let Some(deps_raw) = process_env.get("FFPR_DEPS") else {
        eprintln!(
            "skipping real_data_agp_sim_step_execution_matches_chapter_execution_per_station: FFPR_DEPS not set"
        );
        return;
    };
    let deps_path = PathBuf::from(deps_raw);
    let baseline_plan = deps_path.join("run/baseline/ch1-live-plan.json");
    if !has_verified_game_export("ff5", &process_env)
        || !deps_path.join("knowledge/ff5/files/summary.json").exists()
        || !baseline_plan.exists()
        || !deps_path.join("sim/ff5-start.json").exists()
    {
        eprintln!(
            "skipping real_data_agp_sim_step_execution_matches_chapter_execution_per_station: missing real FF5 data or baseline plan"
        );
        return;
    }

    let agp_deps = make_isolated_real_deps(&deps_path, "agp-real-sim");
    let cli_deps = make_isolated_real_deps(&deps_path, "cli-real-sim");

    let raw_plan = fs::read_to_string(&baseline_plan).expect("read baseline plan");
    let plan: ChapterPlan = serde_json::from_str(&raw_plan).expect("parse baseline plan");

    let agp_env = process_env
        .clone()
        .with_var("FFPR_DEPS", agp_deps.path.to_string_lossy().into_owned());
    save_approved_plan(&agp_env, &plan).await;

    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Sim);
    opts.env = Some(agp_env.clone());
    let module = FfprModule::with_options(opts);
    let run_id = RunId::new();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start");

    let mut steps = Vec::new();
    for _ in 0..200 {
        let out = module
            .call_tool(
                RUN_CHAPTER_STEP_TOOL_NAME,
                json!({}),
                &CallContext::new(run_id),
            )
            .await
            .expect("step");
        assert!(!out.is_error, "{out:?}");
        let val = extract_step_value(&out);
        let running = val.state == ChapterStepState::Running;
        steps.push(val);
        if !running {
            break;
        }
    }
    let end_report = module.end_session().await.expect("end").expect("report");
    module.dispose().await;

    let cli_env = process_env
        .clone()
        .with_var("FFPR_DEPS", cli_deps.path.to_string_lossy().into_owned());
    let cli_plan = plan.clone();
    let cli_env_clone = cli_env.clone();
    let _cli_res = crate::local_exec::run_local_future(
        CancellationToken::new(),
        "real-data-cli",
        move |cancel| async move {
            run_chapter_execution(ChapterExecutionOptions {
                game: "ff5".to_owned(),
                execute: ActiveExecuteMode::Sim,
                plan: &cli_plan,
                progress: None,
                signal: &cancel,
                env: Some(cli_env_clone),
                progress_path: None,
                log_file: None,
                runtime: None,
                assembly: None,
                before_station: None,
                from: None,
                on_event: None,
                now: None,
                warn: None,
            })
            .await
            .map_err(|error| error.to_string())
        },
    )
    .await
    .expect("cli local runtime")
    .expect("cli execution");

    let agp_progress = read_chapter_progress(
        "ff5",
        Some(&chapter_progress_path("ff5", &agp_env)),
        &CancellationToken::new(),
    )
    .await
    .expect("read agp progress")
    .expect("agp progress written");
    let cli_progress = read_chapter_progress(
        "ff5",
        Some(&chapter_progress_path("ff5", &cli_env)),
        &CancellationToken::new(),
    )
    .await
    .expect("read cli progress")
    .expect("cli progress written");

    assert_eq!(agp_progress.status, cli_progress.status);
    let statuses =
        |progress: &ffpr_runner::ChapterProgress| -> Vec<(usize, i64, ChapterStationStatus)> {
            progress
                .segments
                .iter()
                .enumerate()
                .flat_map(|(seg_idx, seg)| {
                    seg.stations
                        .iter()
                        .map(move |sta| (seg_idx, sta.index, sta.status))
                })
                .collect()
        };
    assert_eq!(statuses(&agp_progress), statuses(&cli_progress));

    let final_step = steps.last().expect("at least one step");
    assert_eq!(
        final_step.state,
        if cli_progress.status == ChapterProgressStatus::Done {
            ChapterStepState::Done
        } else {
            ChapterStepState::Blocked
        }
    );
    assert_eq!(
        end_report.goal_met,
        Some(cli_progress.status == ChapterProgressStatus::Done)
    );
    assert_eq!(
        end_report.metrics.get("blocked"),
        Some(
            &(if cli_progress.status == ChapterProgressStatus::Blocked {
                1.0
            } else {
                0.0
            })
        )
    );
}

#[tokio::test]
async fn initialize_advertises_launch_and_non_live_game_launch_returns_not_needed() {
    for (mode, expected_summary) in [
        (ExecuteMode::Sim, "假游戏模式不需要打开游戏"),
        (ExecuteMode::None, "只规划，不需要游戏"),
    ] {
        let (_state, service) = FakePlanningService::new();
        let mut opts = FfprModuleOptions::new(GameKey::Ff5, mode);
        opts.service = Some(service);
        let module = FfprModule::with_options(opts);
        let mut client = RpcClient::spawn(module);

        let init = client
            .send_ok(
                1,
                "initialize",
                json!({
                    "protocol_version": "1.0",
                    "client_name": "agp-test",
                    "client_version": "0.1.0",
                }),
            )
            .await;
        assert_eq!(init["info"]["capabilities"]["launch"], json!(true));

        let launched = client.send_ok(2, "game/launch", json!({})).await;
        assert_eq!(launched["report"]["status"], json!("not_needed"));
        assert_eq!(launched["report"]["summary"], json!(expected_summary));
        client.close().await;
    }
}

#[tokio::test]
async fn live_game_launch_with_sim_io_on_map_returns_ready_over_jsonrpc() {
    use crate::launch::{LaunchBackend, LaunchIoHandle, TitleWaitParams};
    use ffpr_io::live::LaunchError;
    use ffpr_io::{GameIO, Reply};

    struct SimMapLaunchBackend {
        io: Arc<dyn GameIO>,
    }

    #[async_trait]
    impl LaunchBackend for SimMapLaunchBackend {
        async fn snapshot_title_wait(
            &self,
            _game: &str,
            _cancel: &CancellationToken,
        ) -> std::result::Result<TitleWaitParams, LaunchError> {
            Ok(TitleWaitParams::default())
        }

        async fn launch_process(
            &self,
            _game: &str,
            _cancel: &CancellationToken,
        ) -> std::result::Result<Reply, LaunchError> {
            Ok(
                json!({ "state": "started", "already": true, "note": "FF5 已经开着" })
                    .as_object()
                    .cloned()
                    .expect("object"),
            )
        }

        async fn wait_for_title(
            &self,
            _game: &str,
            _params: &TitleWaitParams,
            _cancel: &CancellationToken,
        ) -> std::result::Result<String, LaunchError> {
            Err(LaunchError::Message(
                "already running should not wait for title".to_owned(),
            ))
        }

        fn minimize_if_foreground(&self, _game: &str) -> std::result::Result<bool, String> {
            Ok(false)
        }

        async fn connect_io(
            &self,
            _game: &str,
            _env: &Env,
            _cancel: &CancellationToken,
        ) -> std::result::Result<LaunchIoHandle, String> {
            Ok(LaunchIoHandle::from_io(Arc::clone(&self.io)))
        }
    }

    let (_dir, env) = make_deps_env("launch-sim-map");
    let cancel = CancellationToken::new();
    let data = load_game_data("ff5", &env).expect("fixture game data");
    let graph = load_flag_graph("ff5", &env).ok();
    let opened = open_sim_game(OpenSimGameOptions {
        game: "ff5".to_owned(),
        data: Arc::clone(&data),
        graph,
        signal: Some(cancel.clone()),
        state: None,
        start: None,
        encounters: None,
        milliseconds_per_cell: None,
        seed: None,
        env: Some(env.clone()),
    })
    .await
    .expect("open sim game");
    let before = opened.state.snapshot().position;

    let (_state, service) = FakePlanningService::new();
    let mut opts = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Live);
    opts.service = Some(service);
    opts.env = Some(env);
    opts.launcher = Some(Arc::new(SimMapLaunchBackend {
        io: Arc::new(opened.io),
    }));
    let module = FfprModule::with_options(opts);
    let mut client = RpcClient::spawn(module);
    client.init().await;

    let launched = client.send_ok(2, "game/launch", json!({})).await;
    assert_eq!(launched["report"]["status"], json!("ready"));
    assert!(
        launched["report"]["summary"]
            .as_str()
            .unwrap_or("")
            .contains(&before.map_id.to_string()),
        "unexpected summary: {launched}"
    );
    // Confirm the sim state was untouched (no movement or menu keys).
    assert_eq!(opened.state.snapshot().position, before);
    client.close().await;
}

#[tokio::test]
async fn agp_session_forwards_run_id_to_run_jsonl_and_omits_it_outside_session() {
    let (_dir, env) = make_deps_env("agp-run-forwarding");
    let plan = make_two_segment_plan();
    let cancel = CancellationToken::new();
    let plan_path = chapter_plan_path("ff5", &env);
    let mut store = ChapterPlanStore::load("ff5", Some(&plan_path), &cancel)
        .await
        .expect("load store");
    store.save(&plan, &cancel).await.expect("save plan");

    let data = load_game_data("ff5", &env).expect("fixture game data");
    let graph = load_flag_graph("ff5", &env).expect("fixture flag graph");
    let opened = open_sim_game(OpenSimGameOptions {
        game: "ff5".to_owned(),
        data: Arc::clone(&data),
        graph: Some(graph.clone()),
        signal: Some(cancel.clone()),
        state: None,
        start: None,
        encounters: Some(0.0),
        milliseconds_per_cell: Some(0.0),
        seed: Some(1.0),
        env: Some(env.clone()),
    })
    .await
    .expect("open sim game");
    let shared_io: Arc<dyn ffpr_io::GameIO> = Arc::new(opened.io);

    let mut options = FfprModuleOptions::new(GameKey::Ff5, ExecuteMode::Live);
    options.env = Some(env.clone());
    options.runtime = Some(Arc::new(move |_| {
        let io = Arc::clone(&shared_io);
        let data = Arc::clone(&data);
        let graph = graph.clone();
        Box::pin(async move {
            Ok(ChapterRuntime {
                io,
                data,
                graph: Some(graph),
                state: None,
                bridge_link: None,
            })
        })
    }));
    let module = FfprModule::with_options(options);

    let run_id = RunId::new();
    let run_id_str = run_id.to_string();
    module
        .start_session(SessionStart {
            run_id,
            start_save: None,
        })
        .await
        .expect("start session");

    let step = extract_step_value(
        &module
            .call_tool("run_chapter_step", json!({}), &CallContext::new(run_id))
            .await
            .expect("first step"),
    );
    assert_eq!(step.state, ChapterStepState::Running);
    let _ = module.end_session().await.expect("end session");
    module.dispose().await;

    let raw = tokio::fs::read_to_string(run_file("ff5", &env))
        .await
        .expect("read live run-ff5.jsonl");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(!lines.is_empty());
    for line in &lines {
        let parsed: Value = serde_json::from_str(line).expect("parse jsonl line");
        assert_eq!(
            parsed.get("agpRun").and_then(Value::as_str),
            Some(run_id_str.as_str()),
            "missing or wrong agpRun in {line}"
        );
        // `agpRun` must immediately follow `run`.
        let run_pos = line.find("\"run\":").expect("run key");
        let agp_pos = line.find("\"agpRun\":").expect("agpRun key");
        let chapter_pos = line.find("\"chapter\":").expect("chapter key");
        assert!(
            run_pos < agp_pos && agp_pos < chapter_pos,
            "unexpected field order in {line}"
        );
    }

    // Running directly via `run_chapter_execution` (CLI path, outside an AGP session) omits `agpRun`.
    let (_cli_dir, cli_env) = make_deps_env("agp-run-cli-omitted");
    let cli_data = load_game_data("ff5", &cli_env).expect("cli fixture game data");
    let cli_graph = load_flag_graph("ff5", &cli_env).expect("cli fixture flag graph");
    let cli_opened = open_sim_game(OpenSimGameOptions {
        game: "ff5".to_owned(),
        data: Arc::clone(&cli_data),
        graph: Some(cli_graph.clone()),
        signal: Some(cancel.clone()),
        state: None,
        start: None,
        encounters: Some(0.0),
        milliseconds_per_cell: Some(0.0),
        seed: Some(1.0),
        env: Some(cli_env.clone()),
    })
    .await
    .expect("open cli sim game");
    let cli_io: Arc<dyn ffpr_io::GameIO> = Arc::new(cli_opened.io);
    let _cli_res = run_chapter_execution(ChapterExecutionOptions {
        game: "ff5".to_owned(),
        execute: ActiveExecuteMode::Live,
        plan: &plan,
        progress: None,
        signal: &cancel,
        env: Some(cli_env.clone()),
        progress_path: None,
        log_file: None,
        runtime: Some(Arc::new(move |_| {
            let io = Arc::clone(&cli_io);
            let data = Arc::clone(&cli_data);
            let graph = cli_graph.clone();
            Box::pin(async move {
                Ok(ChapterRuntime {
                    io,
                    data,
                    graph: Some(graph),
                    state: None,
                    bridge_link: None,
                })
            })
        })),
        assembly: None,
        before_station: None,
        from: None,
        on_event: None,
        now: None,
        warn: None,
    })
    .await
    .expect("cli run");
    let cli_raw = tokio::fs::read_to_string(run_file("ff5", &cli_env))
        .await
        .expect("read cli run-ff5.jsonl");
    assert!(!cli_raw.trim().is_empty());
    assert!(!cli_raw.contains("\"agpRun\""), "{cli_raw}");
}
