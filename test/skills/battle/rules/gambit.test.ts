import assert from "node:assert/strict";
import test from "node:test";
import {
  abilityCandidates,
  ailmentOf,
  canHealMember,
  check,
  choose,
  CURES,
  defaultTable,
  explain,
  FAMILIES,
  holds,
  normalize,
  parse,
  RuleError,
  Situation,
  statuses,
  STATUS_ZH,
  TARGETS,
  targetOf,
  VOCABULARY,
  type ElementKnowledge,
  type EnemyResistances,
  type Json,
} from "../../../../src/skills/index.ts";

function bookOf(enemy: unknown): number | undefined {
  if (typeof enemy !== "object" || enemy === null) return undefined;
  const book = (enemy as { book?: unknown }).book;
  return typeof book === "number" ? book : undefined;
}

const ELEMENTS: ElementKnowledge = {
  lookup(enemy: unknown): EnemyResistances | null {
    const book = bookOf(enemy);
    if (book === 9001) return { weak: ["冰"], absorb: ["火"], immune: ["雷"] };
    if (book === 9002) return { weak: ["雷"], absorb: [], immune: ["冰"] };
    return null;
  },
};

const PARTY: Json[] = [
  { name: "角色甲", hp: 60, maxHp: 100, mp: 16, jobName: "白魔法师", status: [] },
  { name: "角色乙", hp: 8, maxHp: 200, mp: 19, jobName: "骑士", status: ["Poison"] },
  { name: "角色丙", hp: 0, maxHp: 215, mp: 19, jobName: "武僧", status: ["UnableFight"] },
  { name: "角色丁", hp: 140, maxHp: 140, mp: 2, jobName: "黑魔法师", status: [] },
];

const ENEMIES: Json[] = [
  { name: "测试首领", id: 9001, book: 9001, hp: 500, maxHp: 650, boss: 1 },
  { name: "测试随从", id: 9002, book: 9002, hp: 100, maxHp: 100 },
  { name: "测试小怪", id: 9003, hp: 0, maxHp: 100 },
];

const ITEMS: Record<string, number> = { 不死鸟之尾: 1, 恢复药: 3 };

function situation(
  actor = "角色甲",
  players: readonly Json[] = PARTY,
  enemies: readonly Json[] = ENEMIES,
  turn = 1,
  boss = true,
  items: Record<string, number> = ITEMS,
  elements: ElementKnowledge | null = ELEMENTS,
): Situation {
  return new Situation(actor, players, enemies, turn, boss, items, elements);
}

void test("the vocabulary and status tables keep their order and text", () => {
  const names = [...VOCABULARY.keys()];
  assert.equal(names.length, 17);
  assert.equal(names[0], "self.hp");
  assert.equal(names.at(-1), "self.status.<状态>");
  assert.equal(VOCABULARY.get("self.hp"), "自己的 HP");
  assert.match(VOCABULARY.get("enemy.name.<怪名>") ?? "", /enemy\.name\./u);
  assert.match(VOCABULARY.get("enemy.id.<编号>") ?? "", /enemy\.id\./u);
  assert.deepEqual(
    [...TARGETS],
    [
      ["敌人", "敌人"],
      ["", "敌人"],
      ["自己", "自己"],
      ["hp最低的同伴", "hp最低的同伴"],
      ["倒下的同伴", "倒下的同伴"],
    ],
  );
  assert.equal(STATUS_ZH.get("Poison"), "毒");
  assert.equal(STATUS_ZH.get("UnableFight"), "战斗不能");
  assert.deepEqual(CURES["毒"], ["解毒", "解毒药"]);
  assert.deepEqual(FAMILIES["治疗"], ["治疗", "救疗"]);
});

void test("the vocabulary reads the situation", () => {
  const s = situation();
  assert.equal(s.value("self.hp"), 60);
  assert.equal(s.value("self.hp_pct"), 60);
  assert.equal(s.value("self.mp"), 16);
  assert.equal(s.value("ally.hp_pct"), 4);
  assert.equal(s.value("ally.dead"), 1);
  assert.equal(s.value("party.alive"), 3);
  assert.equal(s.value("enemy.count"), 2);
  assert.equal(s.value("enemy.boss"), 1);
  assert.equal(Math.round(s.value("enemy.hp_pct") * 10) / 10, 76.9);
  assert.equal(s.value("enemy.name.测试随从"), 1);
  assert.equal(s.value("enemy.name.测试小怪"), 0);
  assert.equal(s.value("enemy.id.9001"), 1);
  assert.equal(s.value("enemy.id.9003"), 0);
  assert.equal(s.value("enemy.weak.冰"), 1);
  assert.equal(s.value("enemy.weak.雷"), 1);
  assert.equal(s.value("enemy.absorbs.火"), 1);
  assert.equal(s.value("item.不死鸟之尾"), 1);
  assert.equal(s.value("item.恢复药"), 3);
  assert.equal(s.value("ally.status.毒"), 1);
  assert.equal(s.value("self.status.毒"), 0);
  assert.equal(s.value("turn"), 1);
  assert.ok(holds("ally.hp_pct < 50 and self.mp >= 4", s));
  assert.ok(!holds("ally.dead == 0", s));
  assert.ok(holds("enemy.boss", s));
  assert.ok(holds(null, s));
});

void test("condition parsing reports unknown words and malformed clauses", () => {
  assert.deepEqual(parse("ally.hp_pct < 50 and self.status.毒"), [
    ["ally.hp_pct", "<", 50],
    ["self.status.毒", null, null],
  ]);
  assert.throws(() => parse("ally.hp < 50"), RuleError);
  assert.throws(() => parse("ally.hp_pct << 50"), RuleError);
  assert.throws(() => parse("enemy.id.wing"), RuleError);
  assert.throws(() => parse("enemy.weak.岩浆"), RuleError);
});

void test("status types read in Chinese", () => {
  assert.deepEqual(statuses({ status: ["Poison", "未知状态", ""] }), ["毒", "未知状态"]);
  assert.deepEqual(statuses(null), []);
  const s = new Situation(
    "角色甲",
    [{ name: "角色甲", hp: 10, maxHp: 10, status: ["Poison"] }],
    [],
  );
  assert.ok(holds("ally.status.毒 >= 1 and self.status.毒", s));
});

void test("the first rule that holds and has a target wins", () => {
  const rules: Json[] = [
    { if: "ally.dead >= 1", do: "白魔法:复活", target: "倒下的同伴" },
    { if: "ally.hp_pct < 50", do: "白魔法:治疗", target: "hp最低的同伴" },
    { if: "item.不死鸟之尾 > 0", do: "道具:不死鸟之尾", target: "倒下的同伴" },
    { do: "攻击" },
  ];
  const s = situation();
  const first = choose(rules, s);
  assert.deepEqual(first, {
    command: "白魔法",
    ability: "复活",
    target: "倒下的同伴",
    whom: "角色丙",
    enemy: null,
    rule: 1,
  });
  const second = choose(rules, s, new Set([1]));
  assert.deepEqual(
    [second.ability, second.target, second.whom],
    ["治疗", "hp最低的同伴", "角色乙"],
  );
});

void test("no rule left means attack", () => {
  const action = choose([{ if: "turn > 3", do: "黑魔法:测试闪雷术" }], situation());
  assert.deepEqual([action.command, action.rule], ["攻击", 0]);
});

void test("the check sends bad tables back with reasons", () => {
  const problems = check({
    角色甲: [{ if: "ally.hp < 50", do: "白魔法:治疗" }],
    角色乙: [{ do: "黑魔法:测试冰结术", target: "最强的敌人" }],
    角色丙: "攻击",
  });
  assert.ok(
    problems.some((problem) => problem.includes("角色甲 第 1 条") && problem.includes("ally.hp")),
  );
  assert.ok(problems.some((problem) => problem.startsWith("角色甲:最后一条")));
  assert.ok(problems.some((problem) => problem.includes("最强的敌人")));
  assert.ok(problems.some((problem) => problem.startsWith("角色丙:")));
});

void test("the check rejects healing a fallen ally instead of reviving", () => {
  assert.deepEqual(
    check({
      角色甲: [{ if: "ally.dead >= 1", do: "白魔法:复活", target: "倒下的同伴" }, { do: "攻击" }],
    }),
    [],
  );
  assert.deepEqual(
    check({
      角色甲: [
        { if: "ally.dead >= 1", do: "道具:不死鸟之尾", target: "倒下的同伴" },
        { do: "攻击" },
      ],
    }),
    [],
  );
  const problems = check({
    角色甲: [{ do: "白魔法:治疗", target: "倒下的同伴" }, { do: "攻击" }],
  });
  assert.ok(
    problems.some(
      (problem) =>
        problem.includes("角色甲 第 1 条") &&
        problem.includes("目标是倒下的同伴") &&
        problem.includes("不是复活类"),
    ),
  );
});

void test("old plans and default rules", () => {
  assert.deepEqual(normalize({ 角色甲: "攻击" }), { 角色甲: [{ do: "攻击" }] });
  assert.deepEqual(normalize({ battle: { 角色甲: [{ do: "防御" }] } }), {
    角色甲: [{ do: "防御" }],
  });
  const table = defaultTable([
    {
      name: "角色甲",
      hp: 100,
      maxHp: 100,
      mp: 20,
      jobName: "白魔法师",
      abilities: [{ name: "治疗", mp: 4 }],
    },
    { name: "角色乙", hp: 100, maxHp: 100, mp: 10, jobName: "骑士" },
  ]);
  assert.ok(table["角色甲"]?.some((rule) => rule.do === "白魔法:治疗+"));
  assert.deepEqual(table["角色乙"]?.at(-1), { do: "攻击" });
  assert.deepEqual(check(table), []);
});

void test("a party member can heal with the right job, MP and spell", () => {
  assert.equal(canHealMember({ ...PARTY[0], abilities: [{ name: "治疗", mp: 4 }] }), true);
  assert.equal(
    canHealMember({ name: "角色丙", hp: 100, maxHp: 100, mp: 10, jobName: "骑士" }),
    false,
  );
  const unreadable = { name: "角色丁", hp: 100, maxHp: 100, mp: 4, jobName: "白魔法师" };
  // 38: a missing/null learned list is not evidence that a white mage knows `治疗` (Cure).
  assert.equal(canHealMember(unreadable), false);
  assert.equal(canHealMember({ ...unreadable, abilities: null }), false);
  assert.equal(canHealMember({ ...unreadable, abilities: [] }), false);
  assert.equal(
    canHealMember({ ...unreadable, mp: 10, abilities: [{ name: "治疗", mp: 4 }] }),
    true,
  );
  assert.equal(
    canHealMember({ name: "角色戊", hp: 100, maxHp: 100, mp: 2, jobName: "白魔法师" }),
    false,
  );
});

void test("items in conditions", () => {
  const s = situation("角色甲", PARTY, ENEMIES, 1, true, { 不死鸟之尾: 1, 恢复药: 3 });
  assert.ok(holds("ally.dead >= 1 and item.不死鸟之尾 > 0", s));
  assert.ok(!holds("item.测试以太 > 0", s));
  const revive = choose(
    [{ if: "ally.dead >= 1", do: "道具:不死鸟之尾", target: "倒下的同伴" }, { do: "攻击" }],
    s,
  );
  assert.deepEqual([revive.command, revive.ability, revive.whom], ["道具", "不死鸟之尾", "角色丙"]);
  assert.deepEqual(
    check({
      角色甲: [{ if: "item.恢复药 > 0", do: "道具:恢复药" }, { do: "攻击" }],
    }),
    [],
  );
});

void test("a status target picks the ailing ally", () => {
  const players: Json[] = [
    { name: "角色乙", hp: 197, maxHp: 197, mp: 19, status: ["毒"] },
    { name: "角色甲", hp: 142, maxHp: 142, mp: 16 },
    { name: "角色丙", hp: 0, maxHp: 215, mp: 19 },
  ];
  const s = situation("角色甲", players, []);
  const action = choose([{ do: "白魔法:解毒", target: "状态:毒" }, { do: "攻击" }], s);
  assert.deepEqual([action.ability, action.target, action.whom], ["解毒", "状态", "角色乙"]);
  assert.deepEqual(
    check({ 角色甲: [{ do: "白魔法:解毒", target: "状态:毒" }, { do: "攻击" }] }),
    [],
  );
  assert.ok(check({ 角色甲: [{ do: "白魔法:解毒", target: "状态:" }, { do: "攻击" }] }).length > 0);
});

void test("best spell candidates", () => {
  assert.deepEqual(abilityCandidates("治疗+"), ["救疗", "治疗"]);
  assert.deepEqual(abilityCandidates("冰冻+"), ["冰冻", "冰结"]);
  assert.deepEqual(abilityCandidates("最强").slice(0, 3), ["烈炎", "冰冻", "震雷"]);
  assert.deepEqual(abilityCandidates("解毒"), ["解毒"]);
});

void test("a blindness cure item is used by anyone", () => {
  const players: Json[] = [
    { name: "角色乙", hp: 197, maxHp: 197, mp: 19, jobName: "骑士" },
    {
      name: "角色甲",
      hp: 142,
      maxHp: 142,
      mp: 16,
      jobName: "白魔法师",
      status: ["Blind"],
    },
  ];
  const s = new Situation("角色乙", players, [], 1, false, { 眼药: 2 });
  const action = choose(
    [
      {
        if: "ally.status.黑暗 >= 1 and item.眼药 > 0",
        do: "道具:眼药",
        target: "状态:黑暗",
      },
      { do: "攻击" },
    ],
    s,
  );
  assert.deepEqual([action.command, action.ability, action.whom], ["道具", "眼药", "角色甲"]);
  s.items = {};
  assert.equal(
    choose([{ if: "item.眼药 > 0", do: "道具:眼药", target: "状态:黑暗" }, { do: "攻击" }], s)
      .command,
    "攻击",
  );
});

void test("targets and ailments strip spaces", () => {
  assert.equal(targetOf({ target: "hp 最低的同伴" }), "hp最低的同伴");
  assert.equal(targetOf({}), "敌人");
  assert.equal(targetOf({ target: "状态: 毒" }), "状态");
  assert.equal(ailmentOf({ target: "状态: 毒" }), "毒");
});

void test("element vocabulary counts weaknesses and absorbs", () => {
  const s = situation("角色丁", [], ENEMIES, 1, false, {}, ELEMENTS);
  assert.equal(s.value("enemy.weak.冰"), 1);
  assert.equal(s.value("enemy.weak.雷"), 1);
  assert.equal(s.value("enemy.absorbs.火"), 1);
  assert.equal(s.value("enemy.absorbs.冰"), 0);
  assert.ok(holds("enemy.weak.冰 >= 1", s));
  assert.ok(!holds("enemy.absorbs.冰", s));
  assert.deepEqual(
    check({
      角色丁: [
        { if: "enemy.weak.冰 >= 1", do: "黑魔法:测试冰结术" },
        { if: "enemy.absorbs.火 >= 1", do: "黑魔法:测试冰结术" },
        { do: "攻击" },
      ],
    }),
    [],
  );
  assert.throws(() => parse("enemy.weak.岩浆"), RuleError);
});

void test("the best spell skips absorbed elements and prefers weaknesses", () => {
  assert.deepEqual(abilityCandidates("最强", { weak: [], absorb: [], immune: [] }).slice(0, 3), [
    "烈炎",
    "冰冻",
    "震雷",
  ]);
  assert.deepEqual(abilityCandidates("最强", { weak: ["雷"], absorb: ["冰"], immune: [] }), [
    "震雷",
    "闪雷",
    "烈炎",
    "火炎",
  ]);
  assert.deepEqual(abilityCandidates("最强", { weak: [], absorb: ["火"], immune: ["冰"] }), [
    "震雷",
    "闪雷",
  ]);
  assert.deepEqual(abilityCandidates("冰结", { weak: [], absorb: ["冰"], immune: [] }), []);
  assert.deepEqual(abilityCandidates("冰结", { weak: [], absorb: [], immune: ["冰"] }), []);
});

void test("actionOf resolves every kind of target", () => {
  const s = situation(
    "角色甲",
    [
      { name: "角色乙", hp: 8, maxHp: 197 },
      { name: "角色甲", hp: 60, maxHp: 142 },
      { name: "角色丙", hp: 0, maxHp: 215 },
    ],
    [],
  );
  const self = choose([{ do: "防御", target: "自己" }], s);
  assert.deepEqual([self.command, self.whom], ["防御", "角色甲"]);
  const fallen = choose([{ do: "道具:不死鸟之尾", target: "倒下的同伴" }], s);
  assert.equal(fallen.whom, "角色丙");
  const none = choose(
    [{ do: "道具:不死鸟之尾", target: "倒下的同伴" }],
    new Situation("角色甲", [], []),
  );
  assert.equal(none.rule, 0);
});

void test("enemy.name counts only living enemies with exactly that name", () => {
  const s = situation(
    "角色乙",
    [{ name: "角色乙", hp: 100, maxHp: 100 }],
    [
      { name: "测试小怪", hp: 240, maxHp: 240 },
      { name: "测试小怪", hp: 0, maxHp: 240 },
      { name: "测试随从", hp: 100, maxHp: 100 },
    ],
  );
  assert.equal(s.value("enemy.name.测试小怪"), 1);
  assert.equal(s.value("enemy.name.测试随从"), 1);
  assert.equal(s.value("enemy.name.幽灵"), 0);
  assert.ok(holds("enemy.name.测试小怪 >= 1", s));
});

void test("enemy.id counts living enemies by battle form and picks the form's rule", () => {
  const players = [{ name: "角色乙", hp: 100, maxHp: 100 }];
  const wingsOpen = new Situation("角色乙", players, [
    { name: "测试首领", id: 9001, hp: 250, maxHp: 250 },
  ]);
  const wingsClosed = new Situation("角色乙", players, [
    { name: "测试首领", id: 9002, hp: 127, maxHp: 250 },
    { name: "测试首领", id: 9002, hp: 0, maxHp: 250 },
  ]);
  assert.equal(wingsOpen.value("enemy.id.9001"), 1);
  assert.equal(wingsClosed.value("enemy.id.9002"), 1);
  assert.equal(wingsClosed.value("enemy.id.9999"), 0);
  const rules = [{ if: "enemy.id.9002 >= 1", do: "防御" }, { do: "攻击" }];
  assert.equal(choose(rules, wingsClosed).command, "防御");
  assert.equal(choose(rules, wingsOpen).command, "攻击");
  assert.deepEqual(check({ 角色乙: rules }), []);
  assert.throws(() => parse("enemy.id.wing"), RuleError);
});

void test("the new enemy targets choose the living index and fail over", () => {
  const s = situation(
    "角色乙",
    [{ name: "角色乙", hp: 100, maxHp: 100 }],
    [
      { name: "测试首领", id: 9001, book: 9001, hp: 200, maxHp: 200 },
      { name: "测试随从", id: 9002, book: 9002, hp: 50, maxHp: 100 },
      { name: "测试小怪", id: 9003, hp: 0, maxHp: 100 },
    ],
    1,
    false,
  );
  assert.equal(choose([{ do: "攻击", target: "敌人:测试首领" }], s).enemy, 0);
  assert.equal(choose([{ do: "攻击", target: "敌人:hp最低" }], s).enemy, 1);
  assert.equal(choose([{ do: "攻击", target: "敌人:弱冰" }], s).enemy, 0);
  assert.equal(choose([{ do: "攻击", target: "敌人" }], s).enemy, null);
  const fallback = choose([{ do: "攻击", target: "敌人:幽灵" }, { do: "防御" }], s);
  assert.deepEqual([fallback.rule, fallback.command, fallback.enemy], [2, "防御", null]);
});

void test("check accepts the new enemy targets and rejects empty names or bad elements", () => {
  assert.deepEqual(
    check({
      角色乙: [
        { if: "enemy.name.测试首领 >= 1", do: "攻击", target: "敌人:测试首领" },
        { do: "攻击" },
      ],
    }),
    [],
  );
  assert.ok(check({ 角色乙: [{ do: "攻击", target: "敌人:" }, { do: "攻击" }] }).length > 0);
  assert.ok(check({ 角色乙: [{ do: "攻击", target: "敌人:弱光" }, { do: "攻击" }] }).length > 0);
});

void test("the five new games only allow attack, defend and items in a rule table", () => {
  const magic = check({ 角色甲: [{ do: "白魔法:治疗" }, { do: "攻击" }] }, "ff6");
  assert.equal(magic.length, 1);
  assert.match(magic[0] ?? "", /白魔法:治疗/u);
  assert.match(magic[0] ?? "", /只能用攻击、防御、道具/u);
  assert.deepEqual(check({ 角色甲: [{ do: "道具:恢复药" }, { do: "攻击" }] }, "ff6"), []);
  assert.deepEqual(check({ 角色甲: [{ do: "防御" }] }, "ff6"), []);
  assert.deepEqual(check({ 角色甲: [{ do: "白魔法:治疗" }, { do: "攻击" }] }, "ff5"), []);
});

void test("explain fills each condition word with the value it read that turn", () => {
  const s = new Situation(
    "角色甲",
    [
      { name: "角色甲", hp: 38, maxHp: 100, mp: 7, status: ["Poison"] },
      { name: "角色乙", hp: 0, maxHp: 100 },
    ],
    [
      { name: "测试小怪", hp: 20, maxHp: 100 },
      { name: "测试小怪", hp: 0, maxHp: 100 },
    ],
    3,
    false,
    { 解毒药: 2 },
  );
  assert.equal(explain("ally.hp_pct < 50", s), "ally.hp_pct(38) < 50");
  assert.equal(
    explain("self.mp >= 4 and enemy.count >= 1", s),
    "self.mp(7) >= 4 and enemy.count(1) >= 1",
  );
  assert.equal(explain("ally.dead >= 1", s), "ally.dead(1) >= 1");
  assert.equal(explain("enemy.hp_pct < 25", s), "enemy.hp_pct(20) < 25");
  assert.equal(explain("item.解毒药 > 0", s), "item.解毒药(2) > 0");
  assert.equal(explain("self.status.毒", s), "self.status.毒(1)");
  assert.equal(explain("", s), "");
});
