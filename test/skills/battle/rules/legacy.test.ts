import assert from "node:assert/strict";
import test from "node:test";
import {
  checkStrategy,
  fromLegacy,
  parseStrategy,
  StrategyError,
  type Strategy,
  type StrategyRule,
} from "../../../../src/skills/index.ts";

const LEGACY = {
  角色甲: [
    { if: "ally.hp_pct < 50", do: "白魔法:测试治疗术", target: "hp最低的同伴" },
    {
      if: "ally.dead >= 1 and item.不死鸟之尾 > 0",
      do: "道具:不死鸟之尾",
      target: "倒下的同伴",
    },
    { if: "enemy.name.测试小怪 >= 2", do: "攻击", target: "敌人:测试小怪" },
    { if: "enemy.id.9001 >= 1", do: "防御" },
    { if: "ally.status.毒 >= 1", do: "白魔法:测试解毒术", target: "状态:毒" },
    { if: "party.alive > 0 and enemy.count > 0 and self.hp < 30", do: "攻击" },
    { if: "enemy.weak.冰 > 0", do: "黑魔法:测试冰结术", target: "敌人:弱冰" },
    {
      if: "enemy.absorbs.火 > 0 and self.status.沉默 >= 1 and turn >= 2",
      do: "攻击",
    },
    {
      if: "enemy.hp_pct < 20 and enemy.boss",
      do: "攻击",
      target: "敌人:hp最低",
    },
    { do: "攻击", target: "自己" },
  ],
};

function parsed(strategy: Strategy): Strategy {
  const result = parseStrategy(strategy);
  if (Array.isArray(result)) assert.fail(result.join("\n"));
  return result;
}

function ruleAt(strategy: Strategy, index: number): StrategyRule {
  const rule = strategy.rules[index];
  assert.ok(rule, `missing rule ${index}`);
  return rule;
}

void test("every old vocabulary word and target converts", () => {
  const strategy = fromLegacy(LEGACY);
  assert.equal(strategy.version, 2);
  assert.deepEqual(strategy.roles, {});
  assert.deepEqual(strategy.reactions, []);
  assert.deepEqual(strategy.phases, []);
  assert.equal(strategy.rules.length, 10);
  assert.equal(ruleAt(strategy, 0).who, "角色甲");
  assert.equal(ruleAt(strategy, 0).if, "ally.lowest(hp_pct).hp_pct < 50");
  assert.equal(ruleAt(strategy, 0).to, "ally.lowest(hp_pct)");
  assert.equal(ruleAt(strategy, 1).if, "ally.count(not alive) >= 1 and item(不死鸟之尾) > 0");
  assert.equal(ruleAt(strategy, 1).to, "ally.first(not alive)");
  assert.equal(ruleAt(strategy, 2).if, 'enemy.count(name == "测试小怪") >= 2');
  assert.equal(ruleAt(strategy, 2).to, "enemy(测试小怪)");
  assert.equal(ruleAt(strategy, 3).if, "enemy(9001).alive");
  assert.equal(ruleAt(strategy, 3).to, undefined);
  assert.equal(ruleAt(strategy, 4).if, "ally.count(has(毒)) >= 1");
  assert.equal(ruleAt(strategy, 4).to, "ally.first(has(毒))");
  assert.equal(ruleAt(strategy, 5).if, "ally.alive > 0 and enemy.alive > 0 and self.hp < 30");
  assert.equal(ruleAt(strategy, 6).if, "enemy.count(weak(冰)) > 0");
  assert.equal(ruleAt(strategy, 6).to, "enemy.first(weak(冰))");
  assert.equal(
    ruleAt(strategy, 7).if,
    "enemy.count(absorbs(火)) > 0 and self.has(沉默) and turn >= 2",
  );
  assert.equal(ruleAt(strategy, 8).if, "enemy.lowest(hp_pct).hp_pct < 20 and battle.boss");
  assert.equal(ruleAt(strategy, 8).to, "enemy.lowest(hp_pct)");
  assert.equal(ruleAt(strategy, 9).to, "self");
  assert.deepEqual(parsed(strategy), strategy);
  assert.deepEqual(checkStrategy(strategy), []);
});

void test("the old {battle: …} wrapper and one-command plans still convert", () => {
  const wrapped = fromLegacy({
    battle: { 角色甲: [{ if: "self.mp >= 4", do: "黑魔法:测试闪雷术" }] },
  });
  assert.equal(wrapped.rules.length, 1);
  const plan = fromLegacy({ 角色甲: "攻击" });
  assert.equal(plan.rules.length, 1);
  assert.equal(plan.rules[0]?.do, "攻击");
});

void test("a malformed old table fails with a Chinese message", () => {
  assert.throws(() => fromLegacy({}), StrategyError);
  assert.throws(() => fromLegacy({ 角色甲: [] }), StrategyError);
  assert.throws(() => fromLegacy({ 角色甲: [{ if: "self.hp", target: "不存在" }] }), StrategyError);
});
