import assert from "node:assert/strict";
import test from "node:test";
import { createPathConditionTable } from "../../../src/host/cli/parity/flag-graph.ts";
import {
  canonicalJson,
  compareUnicodeCodePoints,
  dumpParityTools,
  parseParityDumpArguments,
} from "../../../src/host/cli/parity-dump.ts";
import type { PathCondition } from "../../../src/data/index.ts";

void test("canonicalJson 按 Unicode 码点排序对象键、保留数组原序并采用两格缩进和结尾换行", () => {
  // U+E000 sorts before U+1F600 by Unicode code point even though UTF-16 code units reverse them.
  assert.ok(compareUnicodeCodePoints("\uE000", "\u{1F600}") < 0);

  const formatted = canonicalJson({
    z: 1,
    a: { b: true, a: null },
    B: 2,
    "10": 3,
    "2": 4,
    "\u{1F600}": "emoji",
    "\uE000": "bmp",
    list: [{ z: 2, a: 1 }, {}, []],
  });

  const expected = [
    "{",
    '  "10": 3,',
    '  "2": 4,',
    '  "B": 2,',
    '  "a": {',
    '    "a": null,',
    '    "b": true',
    "  },",
    '  "list": [',
    "    {",
    '      "a": 1,',
    '      "z": 2',
    "    },",
    "    {},",
    "    []",
    "  ],",
    '  "z": 1,',
    '  "\uE000": "bmp",',
    '  "\u{1F600}": "emoji"',
    "}",
    "",
  ].join("\n");

  assert.equal(formatted, expected);
});

void test("canonicalJson 按 JS JSON.stringify 格式输出数字、不转义中文并处理 undefined", () => {
  const formatted = canonicalJson({
    zero: 0,
    negZero: -0,
    wholeFloat: 1.0,
    smallFixed: 1e-6,
    smallSci: 1e-7,
    largeFixed: 1e20,
    largeSci: 1e21,
    omitted: undefined,
    items: [1, undefined, "第 1 章（1–23）\n\t\u0000"],
  });

  const expected = [
    "{",
    '  "items": [',
    "    1,",
    "    null,",
    '    "第 1 章（1–23）\\n\\t\\u0000"',
    "  ],",
    '  "largeFixed": 100000000000000000000,',
    '  "largeSci": 1e+21,',
    '  "negZero": 0,',
    '  "smallFixed": 0.000001,',
    '  "smallSci": 1e-7,',
    '  "wholeFloat": 1,',
    '  "zero": 0',
    "}",
    "",
  ].join("\n");

  assert.equal(formatted, expected);
  assert.throws(() => canonicalJson({ bad: Number.NaN }), /非有限数值/u);
  assert.throws(() => canonicalJson([Number.POSITIVE_INFINITY]), /非有限数值/u);
  assert.throws(() => canonicalJson(Number.NEGATIVE_INFINITY), /非有限数值/u);
});

void test("canonicalJson 将 Map 转字符串键对象、Set 转插入顺序数组并去掉 undefined 字段", () => {
  const map = new Map<unknown, unknown>([
    ["z", 1],
    [2, "two"],
    ["skip", undefined],
    [
      "nested",
      new Map([
        ["b", 2],
        ["a", 1],
      ]),
    ],
    ["set", new Set(["first", "second"])],
    ["obj", { keep: true, drop: undefined }],
  ]);
  const formatted = canonicalJson({
    map,
    set: new Set([3, 1, 2]),
    removed: undefined,
    mixedSet: new Set([new Map([["k", "v"]]), undefined]),
  });

  const expected = [
    "{",
    '  "map": {',
    '    "2": "two",',
    '    "nested": {',
    '      "a": 1,',
    '      "b": 2',
    "    },",
    '    "obj": {',
    '      "keep": true',
    "    },",
    '    "set": [',
    '      "first",',
    '      "second"',
    "    ],",
    '    "z": 1',
    "  },",
    '  "mixedSet": [',
    "    {",
    '      "k": "v"',
    "    },",
    "    null",
    "  ],",
    '  "set": [',
    "    3,",
    "    1,",
    "    2",
    "  ]",
    "}",
    "",
  ].join("\n");

  assert.equal(formatted, expected);
});

void test("canonicalJson 紧凑模式与缩进版共用键排序和数字规则且不带缩进换行", () => {
  const value = { z: 1, a: [true, { b: 1e-7, c: 1.0, d: undefined }] };
  assert.equal(canonicalJson(value, { compact: true }), '{"a":[true,{"b":1e-7,"c":1}],"z":1}');
  assert.equal(canonicalJson({ b: 2, a: 1 }, { compact: true }), '{"a":1,"b":2}');
  assert.equal(canonicalJson({}, { compact: true }), "{}");
});

void test("路径条件表按内容生成 id、按对象身份记忆并原样保留 Condition", () => {
  const table = createPathConditionTable();
  const left: PathCondition = {
    kind: "atom",
    condition: { kind: "unknown", reason: "内容相同的条件" },
  };
  const right: PathCondition = {
    kind: "atom",
    condition: { kind: "unknown", reason: "内容相同的条件" },
  };
  assert.notEqual(left, right);
  const leftRef = table.ref(left);
  const rightRef = table.ref(right);
  assert.deepEqual(leftRef, rightRef);
  assert.equal(table.paths.size, 1);
  assert.deepEqual(table.paths.get(leftRef.$path), {
    kind: "atom",
    condition: { kind: "unknown", reason: "内容相同的条件" },
  });

  const shared: PathCondition = { kind: "always" };
  const sharedRef = table.ref(shared);
  const parent: PathCondition = { kind: "any", values: [shared, shared] };
  const parentRef = table.ref(parent);
  assert.deepEqual(table.paths.get(parentRef.$path), {
    kind: "any",
    values: [sharedRef, sharedRef],
  });
  assert.equal(table.paths.size, 3);
});

void test("路径条件 id 与手算的浅层节点紧凑 JSON SHA-256 一致", () => {
  const table = createPathConditionTable();
  const child: PathCondition = {
    kind: "atom",
    condition: { kind: "unknown", reason: "x" },
  };
  const childText = '{"condition":{"kind":"unknown","reason":"x"},"kind":"atom"}';
  const childId = "9b14ba9b6e5f5af146b974ae6d10374fb611d34ee19799dca07f5d8b0bf11d83";
  const childRef = table.ref(child);
  assert.equal(childRef.$path, childId);
  assert.equal(canonicalJson(table.paths.get(childId), { compact: true }), childText);

  const parent: PathCondition = { kind: "not", value: child };
  const parentText = `{"kind":"not","value":{"$path":"${childId}"}}`;
  const parentId = "c4c646eff9585f2b37f3707af7d5e32977a65256402a43b84fabe04560bee5c2";
  const parentRef = table.ref(parent);
  assert.equal(parentRef.$path, parentId);
  assert.equal(canonicalJson(table.paths.get(parentId), { compact: true }), parentText);
});

void test("parseParityDumpArguments 和 dumpParityTools 解析 tools 子命令并输出对应工具集合", async () => {
  assert.deepEqual(parseParityDumpArguments(["tools", "FF5", "--execute", "sim"]), {
    layer: "tools",
    game: "ff5",
    execute: "sim",
    help: false,
  });
  assert.throws(() => parseParityDumpArguments(["data", "ff5"]), /不支持的对拍层「data」/u);
  assert.deepEqual(parseParityDumpArguments(["data-gamedata", "FF5", "--part", "maps"]), {
    layer: "data-gamedata",
    game: "ff5",
    part: "maps",
    help: false,
  });
  assert.deepEqual(parseParityDumpArguments(["script-summaries", "ff5", "--part=sc_e_0210"]), {
    layer: "script-summaries",
    game: "ff5",
    part: "sc_e_0210",
    help: false,
  });
  assert.deepEqual(parseParityDumpArguments(["flag-graph", "ff5"]), {
    layer: "flag-graph",
    game: "ff5",
    help: false,
  });

  const noneParsed = JSON.parse(await dumpParityTools("ff5", "none")) as {
    tools: { name: string }[];
  };
  assert.deepEqual(
    noneParsed.tools.map((tool) => tool.name),
    ["read_chapter_facts", "read_guide", "submit_chapter_plan", "chapter_status"],
  );

  const simParsed = JSON.parse(await dumpParityTools("ff5", "sim")) as {
    tools: { name: string }[];
  };
  assert.deepEqual(
    simParsed.tools.map((tool) => tool.name),
    [
      "read_chapter_facts",
      "read_guide",
      "submit_chapter_plan",
      "chapter_status",
      "run_chapter_step",
    ],
  );
});
