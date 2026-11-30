import assert from "node:assert/strict";
import test from "node:test";
import {
  cureAilmentOf,
  effectOf,
  enemyIndex,
  fallbackSteps,
  mentionedSkills,
  snapshotEvents,
  StrategyRuntime,
  strategyFor,
  targetNameOf,
  type BattleSnapshot,
  type Strategy,
} from "../../../../src/skills/index.ts";

const BASE: BattleSnapshot = {
  allies: [
    { name: "角色甲", hp: 40, maxHp: 100, mp: 10, status: [] },
    { name: "角色乙", hp: 0, maxHp: 80, mp: 0, status: ["战斗不能"] },
    { name: "角色丙", hp: 80, maxHp: 80, mp: 5, status: ["毒"] },
  ],
  enemies: [
    { name: "测试首领", id: 9001, hp: 200, maxHp: 200, boss: true },
    { name: "测试小怪", id: 9002, hp: 50, maxHp: 100 },
  ],
  actor: "角色甲",
  turn: 1,
  items: { 不死鸟之尾: 2 },
};

function snapshot(overrides: Partial<BattleSnapshot> = {}): BattleSnapshot {
  return { ...BASE, ...overrides };
}

function emptyStrategy(): Strategy {
  return { version: 2, roles: {}, reactions: [], phases: [], rules: [] };
}

void test("reactions run first, then the first matching phase, then the fallback", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [
      {
        who: "all",
        on: "ally.count(not alive) > 0 and item(不死鸟之尾) > 0",
        do: "道具:不死鸟之尾",
        to: "ally.first(not alive)",
      },
    ],
    phases: [
      {
        name: "第一阶段",
        when: "true",
        rules: [
          { who: "角色甲", do: "防御" },
          { who: "all", do: "攻击" },
        ],
      },
    ],
    rules: [],
  };
  const choice = new StrategyRuntime().choices(strategy, snapshot());
  assert.deepEqual(
    choice.steps.map((step) => step.source),
    ["reaction", "phase", "phase", "fallback"],
  );
  const firstStep = choice.steps[0];
  assert.ok(firstStep);
  assert.equal(firstStep.basis, "对策 1");
  const firstTarget = firstStep.target;
  if (firstTarget?.kind !== "unit") assert.fail("expected a unit target");
  assert.equal(firstTarget.unit.name, "角色乙");
  const secondStep = choice.steps[1];
  assert.ok(secondStep);
  assert.equal(secondStep.basis, "阶段「第一阶段」第 1 条");
  assert.equal(secondStep.action.command, "防御");
  assert.deepEqual(choice.skipped, []);
});

void test("phases are tried top down, and a role name matches the current actor", () => {
  const strategy: Strategy = {
    version: 2,
    roles: { 角色甲: "治疗" },
    reactions: [],
    phases: [
      {
        name: "首领还在",
        when: "enemy(9001).alive",
        rules: [{ who: "治疗", do: "防御" }],
      },
      {
        name: "收尾",
        when: "true",
        rules: [{ who: "all", do: "攻击" }],
      },
    ],
    rules: [],
  };
  const first = new StrategyRuntime().choices(strategy, snapshot());
  const firstStep = first.steps[0];
  assert.ok(firstStep);
  assert.equal(firstStep.basis, "阶段「首领还在」第 1 条");
  assert.equal(firstStep.action.command, "防御");

  const second = new StrategyRuntime().choices(
    strategy,
    snapshot({ enemies: [{ name: "测试小怪", id: 9002, hp: 50, maxHp: 100 }] }),
  );
  const secondStep = second.steps[0];
  assert.ok(secondStep);
  assert.equal(secondStep.basis, "阶段「收尾」第 1 条");
  assert.equal(secondStep.action.command, "攻击");
});

void test("a revive rule never lands on a living actor", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "all", do: "道具:不死鸟之尾", to: "self" },
      { who: "all", do: "攻击" },
    ],
  };
  const choice = new StrategyRuntime().choices(strategy, snapshot());
  const step = choice.steps[0];
  assert.ok(step);
  assert.equal(step.action.command, "道具");
  assert.equal(step.effect, "revive");
  assert.equal(step.target?.kind === "unit" ? step.target.unit.name : "", "角色乙");
});

void test("a revive with nobody fallen is skipped, and the next rule fights", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "all", do: "道具:不死鸟之尾", to: "ally.first(not alive)" },
      { who: "all", do: "攻击" },
    ],
  };
  const allAlive = snapshot({
    allies: [{ name: "角色甲", hp: 40, maxHp: 100, mp: 10, status: [] }],
  });
  const choice = new StrategyRuntime().choices(strategy, allAlive);
  assert.equal(choice.steps[0]?.action.command, "攻击");
  assert.equal(choice.skipped[0]?.why, "没有倒下的人");
});

void test("heal and cure pick the lowest-HP or the first ailing ally", () => {
  const heal: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", do: "白魔法:治疗" }],
  };
  const healChoice = new StrategyRuntime().choices(heal, snapshot());
  const healStep = healChoice.steps[0];
  assert.ok(healStep);
  assert.equal(healStep.effect, "heal");
  assert.equal(healStep.target?.kind === "unit" ? healStep.target.unit.name : "", "角色甲");

  const cure: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", do: "道具:解毒药", to: "self" }],
  };
  const cureChoice = new StrategyRuntime().choices(cure, snapshot());
  const cureStep = cureChoice.steps[0];
  assert.ok(cureStep);
  assert.equal(cureStep.effect, "cure");
  assert.equal(cureStep.target?.kind === "unit" ? cureStep.target.unit.name : "", "角色丙");
});

void test("once rules are done for the battle, and any rules once per round", () => {
  const once: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "all", once: true, do: "防御" },
      { who: "all", do: "攻击" },
    ],
  };
  const runtime = new StrategyRuntime();
  const first = runtime.choices(once, snapshot());
  const step = first.steps[0];
  assert.ok(step);
  runtime.done(step, snapshot(), 0);
  const again = runtime.choices(once, snapshot());
  assert.equal(again.steps[0]?.action.command, "攻击");
  assert.equal(again.skipped[0]?.why, "这一战已经做过");

  const any: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "any", do: "防御" },
      { who: "all", do: "攻击" },
    ],
  };
  const anyRuntime = new StrategyRuntime();
  const anyFirst = anyRuntime.choices(any, snapshot());
  const anyStep = anyFirst.steps[0];
  assert.ok(anyStep);
  anyRuntime.done(anyStep, snapshot(), 0);
  const anyAgain = anyRuntime.choices(any, snapshot({ actor: "角色丙" }));
  assert.equal(anyAgain.steps[0]?.action.command, "攻击");
  assert.equal(anyAgain.skipped[0]?.why, "别人这一轮已经做了同一条");
});

void test("a queued effect blocks the same effect on the same target until it lands", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", do: "白魔法:治疗" }],
  };
  const runtime = new StrategyRuntime();
  const first = runtime.choices(strategy, snapshot());
  const step = first.steps[0];
  assert.ok(step);
  runtime.done(step, snapshot(), 1000);
  const blocked = runtime.choices(strategy, snapshot());
  assert.equal(blocked.steps[0]?.source, "fallback");
  assert.equal(blocked.skipped[0]?.why, "同一个目标已经有人下了指令");

  const healed = snapshot({
    allies: [
      { name: "角色甲", hp: 60, maxHp: 100, mp: 10, status: [] },
      { name: "角色乙", hp: 0, maxHp: 80, mp: 0, status: ["战斗不能"] },
      { name: "角色丙", hp: 80, maxHp: 80, mp: 5, status: ["毒"] },
    ],
  });
  runtime.observe(healed, 2000);
  const again = runtime.choices(strategy, healed);
  assert.equal(again.steps[0]?.action.command, "白魔法");
});

void test("the same fallen ally is not revived twice while the first command is queued", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [
      {
        who: "all",
        on: "ally.count(not alive) > 0 and item(不死鸟之尾) > 0",
        do: "道具:不死鸟之尾",
        to: "ally.first(not alive)",
      },
    ],
    phases: [],
    rules: [],
  };
  const runtime = new StrategyRuntime();
  const first = runtime.choices(strategy, snapshot());
  const step = first.steps[0];
  assert.ok(step);
  assert.equal(step.effect, "revive");
  runtime.done(step, snapshot(), 1000);
  const again = runtime.choices(strategy, snapshot());
  assert.equal(again.steps[0]?.source, "fallback");
  assert.equal(again.skipped[0]?.why, "同一个目标已经有人下了指令");
});

void test("a queued effect that waits too long is forgotten", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", do: "白魔法:治疗" }],
  };
  const runtime = new StrategyRuntime();
  const first = runtime.choices(strategy, snapshot());
  const step = first.steps[0];
  assert.ok(step);
  runtime.done(step, snapshot(), 1000);
  runtime.observe(snapshot(), 40_000);
  const again = runtime.choices(strategy, snapshot());
  assert.equal(again.steps[0]?.action.command, "白魔法");
});

void test("two missing-item skips become a gap; broken conditions are recorded once", () => {
  const runtime = new StrategyRuntime();
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [{ who: "all", on: "true", do: "道具:不死鸟之尾", to: "ally.first(not alive)" }],
    phases: [],
    rules: [],
  };
  const step = runtime.choices(strategy, snapshot({ items: {} })).steps[0];
  assert.ok(step);
  runtime.noteSkip(step, "背包里没有「不死鸟之尾」", snapshot({ items: {} }));
  runtime.noteSkip(step, "背包里没有「不死鸟之尾」", snapshot({ items: {} }));
  assert.deepEqual(runtime.gaps(), [{ item: "不死鸟之尾", held: 0, basis: "对策 1", skips: 2 }]);

  const broken: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "all", if: "ally.lowest(hp_pct) < 30", do: "防御" },
      { who: "all", do: "攻击" },
    ],
  };
  const bad = new StrategyRuntime();
  const choice = bad.choices(broken, snapshot());
  assert.equal(choice.steps[0]?.action.command, "攻击");
  assert.match(bad.gaps()[0]?.item ?? "", /规则 1出错:.*不是数/u);
  bad.choices(broken, snapshot());
  assert.equal(bad.gaps().length, 1);
});

void test("a broken phase condition is passed over and recorded", () => {
  const runtime = new StrategyRuntime();
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [
      {
        name: "坏阶段",
        when: "ally.lowest(hp_pct) < 30",
        rules: [{ who: "all", do: "防御" }],
      },
      { name: "好阶段", when: "true", rules: [{ who: "all", do: "攻击" }] },
    ],
    rules: [],
  };
  const choice = runtime.choices(strategy, snapshot());
  assert.equal(choice.steps[0]?.basis, "阶段「好阶段」第 1 条");
  assert.match(runtime.gaps()[0]?.item ?? "", /阶段「坏阶段」的 when出错:.*不是数/u);
});

void test("a broken reaction condition does not block the next rule", () => {
  const runtime = new StrategyRuntime();
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [{ who: "all", on: "enemy.lowest(hp) < 30", do: "防御" }],
    phases: [],
    rules: [{ who: "all", do: "攻击" }],
  };
  const choice = runtime.choices(strategy, snapshot());
  assert.equal(choice.steps[0]?.action.command, "攻击");
  assert.match(runtime.gaps()[0]?.item ?? "", /对策 1出错:.*不是数/u);
});

void test("a table that failed the static check says why once", () => {
  const runtime = new StrategyRuntime();
  runtime.noteTableProblem(["策略里没有规则"]);
  assert.deepEqual(runtime.gaps(), [
    {
      item: "策略表出错:策略里没有规则",
      held: 0,
      basis: "策略表",
      skips: 1,
      error: "策略里没有规则",
    },
  ]);
});

void test("a running countdown flees an ordinary fight but not a boss or NotEscape", () => {
  const runtime = new StrategyRuntime();
  const timer = runtime.choices(emptyStrategy(), snapshot({ timerActive: true, boss: false }));
  const timerStep = timer.steps[0];
  assert.ok(timerStep);
  assert.equal(timerStep.source, "instinct");
  assert.equal(timerStep.action.command, "逃跑");

  const boss = runtime.choices(
    emptyStrategy(),
    snapshot({ timerActive: true, boss: true, notEscape: false }),
  );
  assert.notEqual(boss.steps[0]?.source, "instinct");

  const noFlee = runtime.choices(emptyStrategy(), snapshot({ timerActive: true, boss: false }), {
    fleeOnTimer: false,
  });
  assert.notEqual(noFlee.steps[0]?.source, "instinct");

  // 38: an unknown notEscape must not read as "can flee".
  const unknown = runtime.choices(
    emptyStrategy(),
    snapshot({ timerActive: true, boss: false, notEscape: true }),
  );
  assert.notEqual(unknown.steps[0]?.source, "instinct");
});

void test("with no affordable healer, a low party drinks before the table attacks", () => {
  const weak = snapshot({
    allies: [
      { name: "角色甲", hp: 20, maxHp: 100, mp: 0, status: [] },
      { name: "角色乙", hp: 0, maxHp: 80, mp: 0, status: ["战斗不能"] },
    ],
    items: { 高级恢复药: 2 },
  });
  const choice = new StrategyRuntime().choices(emptyStrategy(), weak, { itemHealHpPercent: 30 });
  const step = choice.steps[0];
  assert.ok(step);
  assert.equal(step.source, "instinct");
  assert.equal(step.action.command, "道具");
  assert.equal(step.target?.kind === "unit" ? step.target.unit.name : "", "角色甲");
});

void test("strategyFor reads v2, converts an old table, and filters by actor", () => {
  const v2: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "角色甲", do: "攻击" }],
  };
  const read = strategyFor(v2);
  assert.ok(!Array.isArray(read));
  assert.equal(read.rules[0]?.do, "攻击");

  const all = strategyFor({ 角色甲: [{ do: "攻击" }] });
  assert.ok(!Array.isArray(all));
  assert.equal(all.rules.length, 1);

  const only = strategyFor({ 角色甲: [{ do: "攻击" }], 角色乙: [{ do: "防御" }] }, "角色甲");
  assert.ok(!Array.isArray(only));
  assert.equal(only.rules.length, 1);
  assert.equal(only.rules[0]?.who, "角色甲");

  const none = strategyFor({ 角色甲: [{ do: "攻击" }] }, "角色乙");
  assert.ok(!Array.isArray(none));
  assert.deepEqual(none.rules, []);

  const broken = strategyFor({});
  assert.ok(Array.isArray(broken));
  assert.match(broken[0] ?? "", /旧规则表是空的/u);
});

void test("mentionedSkills collects actions and names quoted inside conditions", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      {
        who: "all",
        if: 'enemy.count(name == "测试小怪") > 0',
        do: "黑魔法:测试火球",
      },
      { who: "all", if: "enemy(测试首领).used(测试冰结术)", do: "攻击" },
    ],
  };
  const skills = mentionedSkills(strategy);
  assert.ok(skills.has("测试火球"));
  assert.ok(skills.has("测试小怪"));
  assert.ok(skills.has("测试冰结术"));
  assert.ok(skills.has("攻击"));
});

void test("snapshotEvents maps recorded events to the expression shape", () => {
  assert.deepEqual(
    snapshotEvents([
      {
        at: 1,
        actor: "测试首领",
        target: "角色甲",
        action: "测试火球",
        magic: true,
        counter: false,
      },
    ]),
    [
      {
        at: 1,
        actor: "测试首领",
        target: "角色甲",
        ability: "测试火球",
        magic: true,
        countered: false,
      },
    ],
  );
});

void test("enemyIndex counts living enemies only", () => {
  const units = snapshot().enemies;
  const small = units[1];
  const boss = units[0];
  assert.ok(small);
  assert.ok(boss);
  assert.equal(enemyIndex(snapshot(), small), 1);
  assert.equal(enemyIndex(snapshot(), boss), 0);
  assert.equal(enemyIndex(snapshot(), { name: "已死小怪", id: 9999, hp: 0, maxHp: 100 }), null);
});

void test("effectOf and cureAilmentOf recognise revives, cures and healing", () => {
  assert.equal(effectOf({ command: "道具", ability: "不死鸟之尾" }), "revive");
  assert.equal(effectOf({ command: "白魔法", ability: "复活" }), "revive");
  assert.equal(effectOf({ command: "道具", ability: "解毒药" }), "cure");
  assert.equal(effectOf({ command: "道具", ability: "恢复药" }), "heal");
  assert.equal(effectOf({ command: "白魔法", ability: "治疗" }), "heal");
  assert.equal(effectOf({ command: "白魔法", ability: "解毒" }), "cure");
  assert.equal(effectOf({ command: "攻击", ability: "" }), null);
  assert.equal(cureAilmentOf("解毒"), "毒");
  assert.equal(cureAilmentOf("解毒药"), "毒");
  assert.equal(cureAilmentOf("攻击"), null);
});

void test("fallbackSteps heals first only for a healer role", () => {
  const healer: Strategy = {
    version: 2,
    roles: { 角色甲: "治疗" },
    reactions: [],
    phases: [],
    rules: [],
  };
  const steps = fallbackSteps(healer, snapshot());
  assert.equal(steps[0]?.action.command, "白魔法");
  assert.equal(steps.at(-1)?.action.command, "攻击");
  const heal = steps[0];
  assert.ok(heal);
  assert.equal(targetNameOf(heal), "角色甲");

  const plain: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [],
  };
  assert.equal(fallbackSteps(plain, snapshot())[0]?.action.command, "攻击");
});

void test("a flee rule is skipped when the battle cannot be fled", () => {
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      { who: "all", do: "逃跑" },
      { who: "all", do: "攻击" },
    ],
  };
  const choice = new StrategyRuntime().choices(strategy, snapshot({ boss: true }));
  assert.equal(choice.steps[0]?.action.command, "攻击");
  assert.equal(choice.skipped[0]?.why, "这场逃不了");
});
