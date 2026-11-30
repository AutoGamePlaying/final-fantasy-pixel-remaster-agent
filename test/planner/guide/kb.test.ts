import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  Guide,
  guideAliasesPath,
  guideIndexPath,
  loadGuide,
  readGuideAliases,
  type GuideAliasLookup,
  type GuideAliasTable,
} from "../../../src/planner/guide/kb.ts";
import { parse, type Chapter } from "../../../src/planner/guide/ludo.ts";
import { bestiary, sections, shops, treasures } from "../../../src/planner/guide/steam.ts";

const FIXTURES = join(import.meta.dirname, "..", "..", "fixtures", "planner", "guide");

async function fixture(...parts: readonly string[]): Promise<string> {
  return readFile(join(FIXTURES, ...parts), "utf8");
}

const rawWalkthrough = sections(await fixture("steam", "walkthrough.html"));
const missables = sections(await fixture("steam", "missables.html"));
const names = bestiary(await fixture("steam", "bestiary.html"));
const skip = new Set(names.values());
const walkthrough = rawWalkthrough.map((section) => ({
  ...section,
  shops: shops(section, skip),
  treasures: treasures(section, skip),
}));
const village = parse("test-village", await fixture("ludo", "test-village.html"));
const cavern = parse("test-cavern", await fixture("ludo", "test-cavern.html"));
const tower: Chapter = {
  ...village,
  slug: "tower-of-test-town",
  title: "Tower of Test Town",
  tips: ["The test guardian is tough; avoid it."],
};
const aliasTable = JSON.parse(await fixture("aliases", "ff5.json")) as GuideAliasTable;
const aliasLookup: GuideAliasLookup = (title) => aliasTable[title] ?? [];
const guide = new Guide(
  walkthrough,
  names,
  [village, cavern, tower],
  missables,
  { walkthrough: "https://example.test/walkthrough" },
  aliasLookup,
);

void test("lookup finds an area by injected Chinese/Japanese aliases and room suffix", () => {
  const town = guide.lookup("测试镇");
  assert.ok(town.startsWith("【Test Town】"));
  assert.ok(town.includes("A Moss Pup watches the road."));
  assert.ok(town.includes("【Tower of Test Town】"));
  assert.ok(town.includes("ludo.guide 提示:"));
  assert.ok(town.includes("https://example.test/walkthrough"));
  assert.ok(guide.lookup("テストの町").startsWith("【Test Town】"));
  assert.ok(guide.lookup("测试塔").startsWith("【Tower of Test Town】"));
  assert.ok(guide.lookup("测试市场 旅店").startsWith("【Test Market】"));
  assert.ok(guide.lookup("测试飞船 机房").startsWith("【Test Skyship: Part I】"));
  assert.equal(guide.lookup("没有这个地方"), "");
});

void test("without injected aliases only English section titles match", () => {
  const plain = new Guide(walkthrough, names);
  assert.equal(plain.lookup("测试镇"), "");
  assert.ok(plain.lookup("Test Town").startsWith("【Test Town】"));
  assert.deepEqual(plain.areasFor("测试镇"), []);
});

void test("a short generic word does not pull in a longer English area name", () => {
  const wreck = guide.lookup("Test Wreck - Sunken Vessel");
  assert.ok(wreck.startsWith("【Test Wreck】"));
  assert.ok(!wreck.includes("Test Skyship"));
  const pub = guide.lookup("Test Town - Pub");
  assert.ok(pub.startsWith("【Test Town】"));
  assert.ok(pub.includes("【Tower of Test Town】"));
});

void test("lookup by bestiary number, hash number and English name", () => {
  const pup = guide.lookup("1");
  assert.ok(pup.includes("图鉴 #001:Moss Pup"));
  assert.ok(pup.includes("A Moss Pup watches the road."));
  assert.ok(pup.includes("ludo.guide:{'book': 1, 'name': 'Moss Pup'"));
  assert.ok(guide.lookup("#2").includes("图鉴 #002:Cave Wisp"));
  assert.ok(guide.lookup("Cave Wisp").includes("怪物:Cave Wisp"));
  assert.equal(guide.lookup("999"), "");
});

void test("monster notes keep the row and the sentences about that monster", () => {
  const pup = guide.monsterNote(1);
  assert.ok(pup.startsWith("001 Moss Pup (Level 3, HP 24"));
  assert.ok(pup.includes("not dangerous"));
  assert.ok(!pup.includes("The left path"));
  assert.ok(!pup.includes("Cave Wisp"));
  const wisp = guide.monsterNote(2);
  assert.ok(wisp.startsWith("002 Cave Wisp (Level 5, HP 40"));
  assert.ok(wisp.includes("RUN from the Cave Wisp."));
  assert.ok(!wisp.includes("The left path"));
  assert.equal(guide.monsterNote(999), "");
});

void test("a boss with no monster row is read from bosses and tips", () => {
  const chief = guide.monsterNote(90);
  assert.ok(chief.startsWith("Test Chieftain, Twin Sentinels"));
  assert.ok(chief.includes("waits for a challenger"));
});

void test("monster notes stop at the character limit", () => {
  const name = "Test Ogre☆";
  const longTip = `${name} ${"very ".repeat(100)}long.`;
  const empty = parse("empty", "<h1>Empty</h1>");
  const longGuide = new Guide([], new Map([[500, name]]), [{ ...empty, tips: [longTip] }]);
  const note = longGuide.monsterNote(500);
  assert.equal(Array.from(note).length, 300);
});

void test("warnings combine one-visit text and ludo's tough tips", () => {
  assert.deepEqual(guide.warnings("测试塔"), [
    "WARNING: This is a one-visit location.",
    "The test guardian is tough; avoid it.",
  ]);
  const town = guide.warnings("测试镇");
  assert.ok(
    town.includes("Cave Wisps in the cellar are very tough; it is recommended to run from them."),
  );
  assert.ok(town.includes("The Moss Pup is not dangerous unless it calls a friend."));
  assert.ok(town.every((warning) => !warning.startsWith("WARNING")));
});

void test("bossNames reads ludo's boss list without its decoration", () => {
  assert.deepEqual(guide.bossNames("测试塔"), ["Test Chieftain, Twin Sentinels"]);
  assert.deepEqual(guide.bossNames(""), []);
});

void test("lookup with kind lists only shops or only treasure", () => {
  const shops = guide.lookup("测试镇", 1, "shop");
  assert.ok(shops.includes("【Test Town】的商店"));
  assert.ok(shops.includes("旅店(Test Town):Rest 12"));
  assert.ok(shops.includes("武器(Test Town - Armory):Test Blade 150(Attack +8)"));
  assert.ok(shops.includes("Test Guard ?(Defense +5)"));
  const treasure = guide.lookup("测试镇", 1, "treasure");
  assert.ok(treasure.includes("宝箱 [7/225] Test Tower - 2F:Open the chest for a Test Ring."));
  assert.ok(treasure.includes("拾取物 {3/46} Test Town:Inspect the blue pot for a Test Herb."));
  assert.equal(guide.lookup("没有这个地方", 1, "shop"), "");
});

void test("search scans the walkthrough and missables with surrounding lines", () => {
  const pot = guide.search("blue pot");
  assert.ok(pot.startsWith("【Test Town】"));
  assert.ok(pot.includes("Inspect the blue pot for a Test Herb."));
  assert.ok(guide.search("test elder").includes("【Test Village Missables】"));
  assert.equal(guide.search("nothing here"), "");
  assert.ok(guide.lookup("blue pot").includes("Inspect the blue pot for a Test Herb."));
});

void test("area answers are paged by code point and name their source", () => {
  const first = guide.area("Test Town", 20, 1);
  assert.match(first, /第 1\/\d+ 段/);
  assert.match(first, /part=2/);
  assert.ok(first.endsWith("出处:https://example.test/walkthrough"));
  const last = guide.area("Test Town", 20, 999);
  assert.ok(!last.includes("part="));
});

void test("monster shows three lines before the first mention and the requested context", () => {
  const section = {
    title: "Test Town",
    text: ["a", "b", "c", "d", "Moss Pup appears.", "e", "f"].join("\n"),
  };
  const short = new Guide([section], new Map([[1, "Moss Pup"]]));
  const text = short.monster("1", 2);
  assert.ok(text.includes("b\nc\nd\nMoss Pup appears.\ne"));
  assert.ok(!text.includes("\na\nb"));
});

void test("Guide.load reads the index and refreshes ludo monsters from cached pages", async () => {
  const loaded = await Guide.load(join(FIXTURES, "cache", "guide.json"));
  assert.ok(loaded);
  assert.equal(loaded.bestiary.get(1), "Moss Pup");
  assert.equal(loaded.walkthrough[0]?.title, "Test Town");
  assert.equal(loaded.missables[0]?.title, "Test Cave Missables");
  assert.equal(loaded.ludo[0]?.monsters[0]?.level, 8);
  assert.equal(loaded.sources.walkthrough, "https://example.test/walkthrough");
});

void test("a missing pages directory keeps the index's ludo monsters", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    const index = join(directory, "guide.json");
    await cp(join(FIXTURES, "cache", "guide.json"), index);
    const loaded = await Guide.load(index);
    assert.ok(loaded);
    assert.equal(loaded.ludo[0]?.monsters[0]?.level, 3);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("readGuideAliases reads the local file outside knowledgeDir", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    const directory = join(root, "guide-aliases");
    await mkdir(directory, { recursive: true });
    await cp(join(FIXTURES, "aliases", "ff5.json"), join(directory, "ff5.json"));
    const loaded = await readGuideAliases("ff5", { FFPR_DEPS: root });
    assert.equal(loaded.message, "");
    assert.deepEqual(loaded.aliases["Test Town"], ["测试镇", "テストの町"]);
    assert.equal(
      guideAliasesPath("ff5", { FFPR_DEPS: root }),
      join(root, "guide-aliases", "ff5.json"),
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

void test("a missing alias file returns an empty table plus a Chinese hint", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    const loaded = await readGuideAliases("ff5", { FFPR_DEPS: root });
    assert.deepEqual(loaded.aliases, {});
    assert.match(loaded.message, /攻略地名别名不存在/);
    assert.ok(loaded.message.includes(guideAliasesPath("ff5", { FFPR_DEPS: root })));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

void test("loadGuide uses knowledgeDir(game) and injects the alias file", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    await cp(join(FIXTURES, "cache"), join(root, "knowledge", "ff5"), { recursive: true });
    await mkdir(join(root, "guide-aliases"), { recursive: true });
    await cp(join(FIXTURES, "aliases", "ff5.json"), join(root, "guide-aliases", "ff5.json"));
    const loaded = await loadGuide("ff5", { env: { FFPR_DEPS: root } });
    assert.equal(loaded.message, "");
    assert.ok(loaded.guide);
    assert.equal(loaded.guide.bestiary.get(2), "Cave Wisp");
    assert.equal(loaded.guide.ludo[0]?.monsters[0]?.level, 8);
    assert.ok(loaded.guide.lookup("测试镇").startsWith("【Test Town】"));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

void test("a missing cache returns no guide plus Chinese hints instead of throwing", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    const loaded = await loadGuide("ff5", { env: { FFPR_DEPS: root } });
    assert.equal(loaded.guide, null);
    assert.match(loaded.message, /攻略缓存不存在/);
    assert.match(loaded.message, /攻略地名别名不存在/);
    assert.ok(loaded.message.includes(guideIndexPath("ff5", { FFPR_DEPS: root })));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

void test("Guide.load returns null for a missing index and reports bad JSON", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-guide-"));
  try {
    assert.equal(await Guide.load(join(directory, "absent.json")), null);
    const broken = join(directory, "broken.json");
    await writeFile(broken, "{", "utf8");
    await assert.rejects(Guide.load(broken), /读不懂攻略索引/);
    const array = join(directory, "array.json");
    await writeFile(array, "[]", "utf8");
    await assert.rejects(Guide.load(array), /不是 JSON 对象/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
