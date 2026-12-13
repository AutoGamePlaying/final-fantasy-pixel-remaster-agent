import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import type {
  ChapterFacts,
  ChapterPreflight,
  PreflightResult,
} from "../../../src/planner/index.ts";
import {
  blockChapter,
  finishChapter,
  newChapterProgress,
  PLAN_STATION_ACTIONS,
  validateChapterPlan,
  writeChapterProgress,
  type ChapterPlan,
  type StationTarget,
} from "../../../src/runner/index.ts";
import { ChapterGate, chapterToolGuard } from "../../../src/host/dsh/gate.ts";
import {
  chapterStartFlags,
  nextChapterNumber,
  PlanningService,
} from "../../../src/host/dsh/planning.ts";
import {
  planningTools,
  planningToolSpecs,
  PLANNING_TOOL_NAMES,
  type PlanningToolService,
} from "../../../src/host/dsh/tools.ts";

const GATE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "planner", "gate", "deps");
const GUIDE_DEPS = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "host",
  "dsh",
  "guide",
  "deps",
);
// loadGameData reads FFPR_DEPS from process.env (no env option), so point the whole test file at
// the invented gate fixtures. Node's test runner gives each file its own process.
process.env.FFPR_DEPS = GATE_DEPS;
process.env.FFPR_GAME_EXPORT = GATE_DEPS;

const temp = await mkdtemp(join(tmpdir(), "ffpr-dsh-"));
after(async () => {
  await rm(temp, { recursive: true, force: true });
});

function makePlan(overrides: Partial<ChapterPlan> = {}): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "测试章",
    endEvent: { kind: "event", mapId: 501, file: "ev_gate.json", entityId: 2 },
    segments: [
      {
        version: 2,
        index: 0,
        section: "测试段",
        goal: "测试段目标",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: [
          { index: 0, target: { kind: "map", mapId: 501 }, do: "move" },
          { index: 1, target: { kind: "chest", mapId: 501, flagId: 11 }, do: "open" },
        ],
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 1,
      bossLost: { levels: 1, where: null, tries: 1 },
      skipOptional: true,
      healBelowPct: 30,
    },
    ...overrides,
  };
}

function passedPreflight(): ChapterPreflight {
  const result: PreflightResult = {
    ok: true,
    stations: [],
    goal: { status: "met", detail: "测试章目标已核对" },
    problems: [],
    warnings: [],
    timeout: false,
    durationMs: 0,
  };
  return { run: () => Promise.resolve(result) };
}

function service(
  name: string,
  gate = new ChapterGate(),
  preflight: ChapterPreflight = passedPreflight(),
): PlanningService {
  return new PlanningService({
    game: "ff5",
    gate,
    execute: "sim",
    env: { ...process.env, FFPR_DEPS: GATE_DEPS, FFPR_GAME_EXPORT: GATE_DEPS },
    planPath: join(temp, `${name}-plan.json`),
    progressPath: join(temp, `${name}-progress.json`),
    preflight: () => preflight,
  });
}

async function savedPlan(planPath: string): Promise<boolean> {
  try {
    await readFile(planPath, "utf8");
    return true;
  } catch {
    return false;
  }
}

void test("read_guide 按节号和标题读缓存，找不到时给出中文说明", async () => {
  const planning = new PlanningService({
    game: "ff5",
    gate: new ChapterGate(),
    env: { ...process.env, FFPR_DEPS: GUIDE_DEPS },
    planPath: join(temp, "guide-plan.json"),
    progressPath: join(temp, "guide-progress.json"),
  });
  assert.match(await planning.guide(1), /【测试起点】\n测试起点正文/u);
  assert.match(await planning.guide("测试港"), /测试港正文/u);
  assert.match(await planning.guide(99), /没有第 99 节/u);
  assert.match(await planning.guide("不存在的地方"), /没有「不存在的地方」这一节/u);
  assert.match(await planning.guide("  "), /要写小节标题/u);
});

void test("read_chapter_facts 返回带引用键的本章事实单", async () => {
  const planning = service("facts");
  const text = await planning.facts(1);
  assert.match(text, /第 1 章事实单/u);
  assert.match(text, /引用键/u);
  assert.match(text, /数据缺口与说明/u);
});

void test("章起始旗标按事实单的剧情窗口补齐", () => {
  const facts = { flagRange: { start: 3, endExclusive: 5 } } as ChapterFacts;
  assert.deepEqual(chapterStartFlags(facts), {
    "ScenarioFlag1[1]": 1,
    "ScenarioFlag1[2]": 1,
  });
  const unknown = { flagRange: null } as ChapterFacts;
  assert.deepEqual(chapterStartFlags(unknown), {});
});

void test("提交被退回时列出问题和候选，且不保存", async () => {
  const planning = service("rejected");
  const broken = makePlan();
  const segment = broken.segments[0];
  assert.ok(segment !== undefined);
  const plan: ChapterPlan = {
    ...broken,
    segments: [
      {
        ...segment,
        stations: [
          {
            index: 0,
            target: { kind: "event", mapId: 501, file: "ev_gate.json", entityId: 8 },
            do: "story",
          },
        ],
      },
    ],
  };
  const outcome = await planning.submit(plan);
  assert.equal(outcome.accepted, false);
  assert.match(outcome.text, /被退回/u);
  assert.match(outcome.text, /不唯一/u);
  assert.match(outcome.text, /候选/u);
  assert.equal(await savedPlan(join(temp, "rejected-plan.json")), false);
  assert.equal(planning.owner(), null);
});

void test("提交通过时原子保存、章状态变成等待执行，并拒绝其他规划工具", async () => {
  const planning = service("accepted");
  const outcome = await planning.submit(makePlan());
  assert.equal(outcome.accepted, true, outcome.text);
  assert.match(outcome.text, /已提交，执行器将接手第 1 章/u);
  assert.equal(await savedPlan(join(temp, "accepted-plan.json")), true);
  assert.deepEqual(planning.owner(), { chapter: 1, phase: "waiting" });
  assert.match(await planning.status(), /第 1 章：等待执行/u);

  const guard = chapterToolGuard(() => planning.owner());
  assert.equal(guard({ name: "chapter_status" } as never), undefined);
  const waitingDenial = guard({ name: "read_chapter_facts" } as never);
  assert.match(
    typeof waitingDenial === "string" ? waitingDenial : "",
    /计划已经提交，正在等执行器接手/u,
  );
});

void test("execute=none 时计划只保存，不启动执行器，状态写明未执行", async () => {
  let handoffCalls = 0;
  const gate = new ChapterGate();
  const planning = new PlanningService({
    game: "ff5",
    gate,
    execute: "none",
    env: { ...process.env, FFPR_DEPS: GATE_DEPS, FFPR_GAME_EXPORT: GATE_DEPS },
    planPath: join(temp, "none-plan.json"),
    progressPath: join(temp, "none-progress.json"),
    preflight: () => passedPreflight(),
    handoff: {
      start: () => {
        handoffCalls += 1;
        return Promise.resolve();
      },
    },
  });
  const outcome = await planning.submit(makePlan());
  assert.equal(outcome.accepted, true, outcome.text);
  assert.match(outcome.text, /未执行/u);
  assert.match(outcome.text, /execute=none/u);
  assert.equal(handoffCalls, 0);
  assert.equal(planning.owner(), null);
  assert.equal(await savedPlan(join(temp, "none-plan.json")), true);
  assert.match(await planning.status(), /计划已通过，未执行（execute=none）/u);
});

void test("离线当前章取进度与终局快照里更靠后的一章", () => {
  const plan = makePlan();
  const running = newChapterProgress(plan, { game: "ff5", now: "2026-11-23T00:00:00.000Z" });
  const done = finishChapter(running, "2026-11-23T00:10:00.000Z");
  assert.equal(nextChapterNumber(null, null), 1);
  assert.equal(nextChapterNumber(done, null), 2);
  assert.equal(nextChapterNumber(null, 5), 6);
  assert.equal(nextChapterNumber(done, 5), 6);
  assert.equal(nextChapterNumber(null, 23), null);
});

void test("假游戏预跑的警告不挡提交", async () => {
  const warned: ChapterPreflight = {
    run: () =>
      Promise.resolve({
        ok: true,
        stations: [],
        goal: { status: "met", detail: "测试章目标已核对" },
        problems: [],
        warnings: ["预跑提醒：刷怪点这次没有遇到怪"],
        timeout: false,
        durationMs: 1,
      }),
  };
  const planning = service("preflight-warned", new ChapterGate(), warned);
  const outcome = await planning.submit(makePlan());
  assert.equal(outcome.accepted, true, outcome.text);
  assert.match(outcome.text, /预跑提醒/u);
  assert.equal(await savedPlan(join(temp, "preflight-warned-plan.json")), true);
});

void test("假游戏预跑退回时不保存，也不启动执行器", async () => {
  let preflightCalls = 0;
  let handoffCalls = 0;
  const failed: ChapterPreflight = {
    run: () => {
      preflightCalls += 1;
      return Promise.resolve({
        ok: false,
        stations: [],
        goal: { status: "unmet", detail: "收尾事件的旗标没置位" },
        problems: ["第 1 段第 3 站（story 事件 501:ev_gate.json#2）：失败，事件没有触发"],
        warnings: ["预跑提醒：这条不挡提交"],
        timeout: false,
        durationMs: 1,
      });
    },
  };
  const gate = new ChapterGate();
  const planning = new PlanningService({
    game: "ff5",
    gate,
    execute: "sim",
    env: { ...process.env, FFPR_DEPS: GATE_DEPS, FFPR_GAME_EXPORT: GATE_DEPS },
    planPath: join(temp, "preflight-fail-plan.json"),
    progressPath: join(temp, "preflight-fail-progress.json"),
    preflight: () => failed,
    handoff: {
      start: () => {
        handoffCalls += 1;
        return Promise.resolve();
      },
    },
  });
  const outcome = await planning.submit(makePlan());
  assert.equal(outcome.accepted, false);
  assert.match(outcome.text, /假游戏预跑没通过/u);
  assert.match(outcome.text, /第 1 段第 3 站/u);
  assert.match(outcome.text, /预跑提醒/u);
  assert.equal(await savedPlan(join(temp, "preflight-fail-plan.json")), false);
  assert.equal(preflightCalls, 1);
  assert.equal(handoffCalls, 0);
  assert.equal(planning.owner(), null);
});

void test("执行中与阻塞都拒绝其他工具，完成后放行；阻塞时不能重交", async () => {
  const gate = new ChapterGate();
  const planning = service("progress", gate);
  const plan = makePlan();
  assert.equal((await planning.submit(plan)).accepted, true);

  const running = newChapterProgress(plan, { game: "ff5", now: "2026-11-23T00:00:00.000Z" });
  await writeChapterProgress("ff5", running, join(temp, "progress-progress.json"));
  await planning.refreshOwner();
  assert.deepEqual(planning.owner(), { chapter: 1, phase: "running" });
  assert.match(await planning.status(), /第 1 章：执行中/u);
  const guard = chapterToolGuard(() => planning.owner());
  const runningDenial = guard({ name: "read_guide" } as never);
  assert.match(typeof runningDenial === "string" ? runningDenial : "", /正由执行器在后台跑/u);
  assert.equal((await planning.submit(plan)).accepted, false);

  const blocked = blockChapter(running, "测试阻塞：脚本对不上", "2026-11-23T00:05:00.000Z");
  await writeChapterProgress("ff5", blocked, join(temp, "progress-progress.json"));
  await planning.refreshOwner();
  assert.deepEqual(planning.owner(), { chapter: 1, phase: "blocked" });
  assert.match(await planning.status(), /第 1 章：阻塞/u);
  const blockedDenial = guard({ name: "submit_chapter_plan" } as never);
  assert.match(typeof blockedDenial === "string" ? blockedDenial : "", /等待开发修复/u);

  const done = finishChapter(blocked, "2026-11-23T00:10:00.000Z");
  await writeChapterProgress("ff5", done, join(temp, "progress-progress.json"));
  await planning.refreshOwner();
  assert.equal(planning.owner(), null);
  assert.match(await planning.status(), /第 1 章：完成/u);
  assert.equal(guard({ name: "read_guide" } as never), undefined);
});

void test("四个工具的定义和结果都是面向模型的中文", async () => {
  const planning = service("tools");
  const tools = planningTools(planning, {
    toolTimeoutMs: 1000,
    submitTimeoutMs: 1000,
    execute: "sim",
  });
  assert.deepEqual(
    tools.map((definition) => definition.name),
    PLANNING_TOOL_NAMES,
  );
  for (const definition of tools) {
    assert.match(definition.description, /[\u4e00-\u9fff]/u);
  }
  const exec = { signal: new AbortController().signal } as never;
  const facts = tools.find((definition) => definition.name === "read_chapter_facts");
  const guide = tools.find((definition) => definition.name === "read_guide");
  const status = tools.find((definition) => definition.name === "chapter_status");
  const submit = tools.find((definition) => definition.name === "submit_chapter_plan");
  assert.ok(facts && guide && status && submit);

  assert.match((await facts.execute({ chapter: 1 }, exec)) as string, /第 1 章事实单/u);
  assert.match((await guide.execute({ section: 1 }, exec)) as string, /攻略缓存不存在/u);
  assert.match((await status.execute({}, exec)) as string, /还没有提交任何章计划/u);
  assert.match(
    (await submit.execute({ plan: makePlan({ chapter: 0 }) }, exec)) as string,
    /结构校验/u,
  );
  assert.match(
    (await submit.execute({ plan: makePlan() }, exec)) as string,
    /已提交，执行器将接手第 1 章/u,
  );
});

void test("read_guide 工具支持按标题和节号（含 0）读攻略，非法参数返回中文提示且不调 guide", async () => {
  const guideCalls: (string | number)[] = [];
  const fakeService: PlanningToolService = {
    facts: () => Promise.resolve(""),
    guide: (section) => {
      guideCalls.push(section);
      return Promise.resolve(`攻略原文：${String(section)}`);
    },
    submit: () => Promise.resolve({ accepted: true, text: "" }),
    status: () => Promise.resolve(""),
  };
  const limits = { toolTimeoutMs: 1000, submitTimeoutMs: 1000, execute: "none" as const };
  const spec = planningToolSpecs(fakeService, limits).find((tool) => tool.name === "read_guide");
  assert.ok(spec !== undefined);
  const signal = new AbortController().signal;

  assert.equal(await spec.execute({ section: "测试港" }, signal), "攻略原文：测试港");
  assert.equal(await spec.execute({ section: "  测试港  " }, signal), "攻略原文：测试港");
  assert.equal(await spec.execute({ section: 0 }, signal), "攻略原文：0");
  assert.equal(await spec.execute({ section: 2 }, signal), "攻略原文：2");
  assert.deepEqual(guideCalls, ["测试港", "测试港", 0, 2]);

  const invalidCases: readonly { readonly args: unknown; readonly expected: RegExp }[] = [
    { args: { section: "" }, expected: /read_guide 要写 section/u },
    { args: { section: "   \t\n " }, expected: /read_guide 要写 section/u },
    { args: { section: -1 }, expected: /0 以上的整数/u },
    { args: { section: 1.5 }, expected: /0 以上的整数/u },
    { args: null, expected: /参数要是对象/u },
    { args: undefined, expected: /参数要是对象/u },
    { args: "测试港", expected: /参数要是对象/u },
    { args: 0, expected: /参数要是对象/u },
    { args: [], expected: /参数要是对象/u },
  ];
  for (const invalid of invalidCases) {
    const reply = await spec.execute(invalid.args, signal);
    assert.match(reply, invalid.expected);
  }
  assert.deepEqual(guideCalls, ["测试港", "测试港", 0, 2]);

  const planning = new PlanningService({
    game: "ff5",
    gate: new ChapterGate(),
    env: { ...process.env, FFPR_DEPS: GUIDE_DEPS },
    planPath: join(temp, "guide-tool-plan.json"),
    progressPath: join(temp, "guide-tool-progress.json"),
  });
  const dshGuide = planningTools(planning, limits).find((tool) => tool.name === "read_guide");
  assert.ok(dshGuide !== undefined);
  const exec = { signal } as never;
  assert.match((await dshGuide.execute({ section: "测试港" }, exec)) as string, /测试港正文/u);
  assert.match((await dshGuide.execute({ section: 0 }, exec)) as string, /【序章】\n测试序章/u);
});

function targetOfKind(kind: StationTarget["kind"]): StationTarget {
  switch (kind) {
    case "map":
      return { kind, mapId: 501 };
    case "event":
    case "npc":
      return { kind, mapId: 501, file: "ev_gate.json", entityId: 1 };
    case "chest":
      return { kind, mapId: 501, flagId: 11 };
    case "hiddenItem":
      return { kind, mapId: 501, flagId: 11 };
    case "shop":
      return { kind, shopId: 601 };
    case "boss":
      return { kind, groupId: 901 };
    case "exit":
    case "savePoint":
    case "restorePoint":
      return { kind, mapId: 501, cell: [0, 0] };
  }
}

void test("submit 工具说明的 do 列表与结构校验逐项一致", () => {
  const tools = planningTools(service("action-guide"), {
    toolTimeoutMs: 1000,
    submitTimeoutMs: 1000,
    execute: "sim",
  });
  const description = tools.find((tool) => tool.name === "submit_chapter_plan")?.description;
  assert.ok(description !== undefined);
  const section = description
    .split("站.do 合法值、含义和 target 限制：\n")[1]
    ?.split("\n\n最小完整示例")[0];
  assert.ok(section !== undefined);
  const documented = [...section.matchAll(/^- ([a-z]+)：/gmu)].map((match) => match[1]);
  const accepted: string[] = [];
  for (const action of PLAN_STATION_ACTIONS) {
    const kind = action.targets[0];
    const plan = makePlan();
    const segment = plan.segments[0];
    assert.ok(segment !== undefined);
    const extra =
      action.action === "choose"
        ? { choose: 0 }
        : action.action === "grind"
          ? { until: { battles: 1 } }
          : action.action === "buy"
            ? { items: [{ item: "测试药水", count: 1 }] }
            : {};
    const candidate = {
      ...plan,
      segments: [
        {
          ...segment,
          stations: [
            { index: 0, target: targetOfKind(kind), do: action.action, ...extra },
            ...segment.stations.slice(1),
          ],
        },
      ],
    };
    const validation = validateChapterPlan(candidate);
    assert.ok(validation.ok, `${action.action}:\n${validation.problems.join("\n")}`);
    accepted.push(action.action);
  }
  assert.deepEqual(documented, accepted);
});

void test("预跑兜底退回带同站具体原因，并指出假游戏缺口不能靠换动作绕过", async () => {
  const detail = "假游戏不支持效果 选项数量不对（0）（脚本 sc_test 第 2 条）";
  const failed: ChapterPreflight = {
    run: () =>
      Promise.resolve({
        ok: false,
        stations: [],
        goal: {
          status: "unavailable",
          detail: "scenarioflags 没有返回 ScenarioFlag1[1]",
        },
        problems: [
          `第 1 段第 1 站（move map:501）：失败，${detail}`,
          "第 1 段第 1 站用了兜底「retry」：station-error",
          "第 1 段第 1 站用了兜底「stop」：station-error",
          "章目标没有核对通过（unavailable）：scenarioflags 没有返回 ScenarioFlag1[1]",
        ],
        warnings: [],
        timeout: false,
        durationMs: 1,
      }),
  };
  const tools = planningTools(service("preflight-detail", new ChapterGate(), failed), {
    toolTimeoutMs: 1000,
    submitTimeoutMs: 1000,
    execute: "sim",
  });
  const submit = tools.find((tool) => tool.name === "submit_chapter_plan");
  assert.ok(submit);
  const exec = { signal: new AbortController().signal } as never;
  const text = (await submit.execute({ plan: makePlan() }, exec)) as string;
  assert.equal((text.match(/具体原因：/gu) ?? []).length, 2);
  assert.match(text, new RegExp(`具体原因：${detail}`, "u"));
  assert.match(text, /换 do、改 turnBack 或反复重试都不能绕过/u);
  assert.match(text, /收尾旗标不可读不是靠新 do 或 turnBack 能解决的/u);
});
