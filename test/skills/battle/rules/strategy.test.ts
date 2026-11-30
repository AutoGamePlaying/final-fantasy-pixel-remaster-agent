import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import {
  checkStrategy,
  parseAction,
  parseStrategy,
  type Strategy,
} from "../../../../src/skills/index.ts";

const FIXTURES = join(
  import.meta.dirname,
  "..",
  "..",
  "..",
  "fixtures",
  "skills",
  "battle",
  "rules",
);

async function fixture(name: string): Promise<unknown> {
  return JSON.parse(await readFile(join(FIXTURES, name), "utf8")) as unknown;
}

function parsed(value: unknown): Strategy {
  const result = parseStrategy(value);
  if (Array.isArray(result)) assert.fail(result.join("\n"));
  return result;
}

function errorsOf(value: unknown): string[] {
  const result = parseStrategy(value);
  assert.ok(Array.isArray(result), "expected a Chinese error list");
  return result;
}

void test("a strategy with only flat rules parses", () => {
  const strategy = parsed({
    version: 2,
    summary: "测试",
    roles: { 角色甲: "治疗" },
    rules: [
      {
        who: "角色甲",
        if: "ally.any(hp_pct < 50)",
        do: "白魔法:治疗",
        to: "self",
      },
    ],
  });
  assert.equal(strategy.version, 2);
  assert.equal(strategy.summary, "测试");
  assert.deepEqual(strategy.roles, { 角色甲: "治疗" });
  assert.equal(strategy.rules.length, 1);
  assert.equal(strategy.rules[0]?.to, "self");
  assert.deepEqual(strategy.phases, []);
});

void test("the two invented strategies parse with reactions and phases", async () => {
  const phases = parsed(await fixture("phases.json"));
  assert.equal(phases.phases.length, 2);
  assert.equal(phases.phases[0]?.name, "护盾阶段");
  const reactions = parsed(await fixture("reactions.json"));
  assert.equal(reactions.reactions.length, 2);
  assert.equal(reactions.reactions[1]?.on, "enemy(测试首领).used(any_magic)");
  assert.equal(reactions.phases[1]?.name, "收尾");
});

void test("expression errors carry the phase, rule and character position", () => {
  const errors = errorsOf({
    version: 2,
    phases: [
      {
        name: "护盾阶段",
        when: "true",
        rules: [
          { who: "all", do: "攻击" },
          { who: "all", if: "self.hass(毒)", do: "攻击" },
        ],
      },
    ],
  });
  assert.deepEqual(errors, [
    "阶段「护盾阶段」第 2 条规则的 if 第 6 个字:不认识的方法 hass,是不是 has?",
  ]);
});

void test("parse collects several errors instead of stopping at the first", () => {
  const errors = errorsOf({
    version: 1,
    roles: { 角色甲: 3 },
    rules: [
      { who: "", do: "攻击", once: "yes" },
      { who: "all", if: "self.hp <", do: "不知道:什么", to: "battle.seconds" },
    ],
  });
  assert.ok(errors.some((error) => error.includes("version 要写成 2")));
  assert.ok(errors.some((error) => error.includes("roles 里的「角色甲」")));
  assert.ok(errors.some((error) => error.includes("缺少 who")));
  assert.ok(errors.some((error) => error.includes("once:只能是 true 或 false")));
  assert.ok(errors.some((error) => error.includes("的 to:要选一个单位")));
});

void test("phases and rules are exclusive", () => {
  const errors = errorsOf({
    version: 2,
    phases: [{ name: "一", rules: [{ who: "all", do: "攻击" }] }],
    rules: [{ who: "all", do: "防御" }],
  });
  assert.ok(errors.some((error) => error.includes("phases 和 rules 只能二选一")));
});

void test("a reaction needs on, and a phase needs a name and rules", () => {
  const errors = errorsOf({
    version: 2,
    reactions: [{ who: "all", do: "攻击" }],
    phases: [{ when: "true" }],
  });
  assert.ok(errors.some((error) => error.includes("缺少 on")));
  assert.ok(errors.some((error) => error.includes("缺少 name")));
  assert.ok(errors.some((error) => error.includes("缺少 rules")));
});

void test("a JSON string is accepted; broken JSON is reported", () => {
  const strategy = parsed('{"version":2,"rules":[{"who":"all","do":"攻击"}]}');
  assert.equal(strategy.rules.length, 1);
  const errors = errorsOf("{not json");
  assert.ok(errors[0]?.includes("不是合法的 JSON"));
});

void test("do accepts the commands, items and abilities with or without an ability name", () => {
  assert.deepEqual(parseAction("攻击"), { command: "攻击", ability: "" });
  assert.deepEqual(parseAction("防御"), { command: "防御", ability: "" });
  assert.deepEqual(parseAction("换列"), { command: "换列", ability: "" });
  assert.deepEqual(parseAction("逃跑"), { command: "逃跑", ability: "" });
  assert.deepEqual(parseAction("道具:不死鸟之尾"), {
    command: "道具",
    ability: "不死鸟之尾",
  });
  assert.deepEqual(parseAction("白魔法:治疗+"), {
    command: "白魔法",
    ability: "治疗+",
  });
  assert.deepEqual(parseAction("召唤"), { command: "召唤", ability: "" });
  assert.deepEqual(parseAction("黑魔法:最强"), {
    command: "黑魔法",
    ability: "最强",
  });
  assert.equal(parseAction("道具"), null);
  assert.equal(parseAction("道具:"), null);
  assert.equal(parseAction(":"), null);
  assert.equal(parseAction("白魔法:治:疗"), null);
});

void test("checkStrategy accepts 逃跑 as a rule action", () => {
  const strategy = parsed({
    version: 2,
    rules: [
      { who: "all", if: "enemy.boss", do: "逃跑" },
      { who: "all", do: "攻击" },
    ],
  });
  assert.deepEqual(checkStrategy(strategy, ["角色甲", "角色乙"]), []);
});

void test("checkStrategy accepts a party that matches the names and roles", async () => {
  const phases = parsed(await fixture("phases.json"));
  assert.deepEqual(checkStrategy(phases, ["角色甲", "角色乙", "角色丙"]), []);
  const reactions = parsed(await fixture("reactions.json"));
  assert.deepEqual(checkStrategy(reactions, ["角色甲", "角色乙", "角色丙"]), []);
  assert.deepEqual(checkStrategy(reactions, [{ name: "角色甲" }, { name: "角色乙" }]), [
    "阶段「收尾」第 1 条规则:队伍里没有「角色丙」",
  ]);
});

void test("checkStrategy rejects a fallen target when the action is not a revive", () => {
  const good = parsed({
    version: 2,
    rules: [
      {
        who: "all",
        if: "ally.count(not alive) > 0",
        do: "白魔法:复活",
        to: "ally.first(not alive)",
      },
      { who: "all", do: "攻击" },
    ],
  });
  assert.deepEqual(checkStrategy(good, ["角色甲", "角色乙"]), []);

  const bad = parsed({
    version: 2,
    rules: [
      {
        who: "all",
        if: "ally.count(not alive) > 0",
        do: "白魔法:治疗",
        to: "ally.first(not alive)",
      },
      { who: "all", do: "攻击" },
    ],
  });
  const problems = checkStrategy(bad, ["角色甲", "角色乙"]);
  assert.ok(
    problems.some(
      (problem) =>
        problem.includes("第 1 条规则") &&
        problem.includes("目标是倒下的同伴") &&
        problem.includes("不是复活类"),
    ),
  );
});

void test("checkStrategy rejects duplicate phase names and an empty strategy", () => {
  const duplicate = parsed({
    version: 2,
    phases: [
      { name: "第一阶段", rules: [{ who: "all", do: "攻击" }] },
      { name: "第一阶段", rules: [{ who: "all", do: "防御" }] },
    ],
  });
  assert.ok(
    checkStrategy(duplicate).some((problem) => problem.includes("阶段名「第一阶段」重复了")),
  );
  assert.deepEqual(checkStrategy({ version: 2 }), ["策略里没有规则"]);
});

void test("a table that compared a unit with a number fails checkStrategy", () => {
  const table = {
    version: 2,
    summary: "测试地下一层",
    roles: { 角色甲: "治疗" },
    reactions: [],
    phases: [
      {
        name: "保命",
        when: "ally.count(not alive) >= 2 or ally.lowest(hp_pct) < 30",
        rules: [{ who: "all", do: "防御" }],
      },
    ],
    rules: [],
  };
  const problems = checkStrategy(table);
  assert.equal(problems.length, 1);
  assert.match(problems[0] ?? "", /阶段「保命」的 when 第 \d+ 个字/u);
  assert.match(problems[0] ?? "", /不是数/u);
  assert.match(problems[0] ?? "", /ally\.lowest\(hp_pct\)\.hp_pct < 30/u);
});
