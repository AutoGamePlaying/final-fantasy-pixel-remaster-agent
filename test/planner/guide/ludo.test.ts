import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import {
  asDict,
  attributesOf,
  monstersIn,
  parse,
  parseMonster,
  slugs,
  textLines,
  unescapeHtml,
} from "../../../src/planner/guide/ludo.ts";

const FIXTURES = join(import.meta.dirname, "..", "..", "fixtures", "planner", "guide");

async function fixture(...parts: readonly string[]): Promise<string> {
  return readFile(join(FIXTURES, ...parts), "utf8");
}

const village = parse("test-village", await fixture("ludo", "test-village.html"));

void test("ludo parses a chapter's summary, prerequisites, steps, tips and links", () => {
  assert.equal(village.title, "Test Town (Test Village and Cavern)");
  assert.equal(village.summary, "A quiet village built only for parser tests.");
  assert.deepEqual(village.prerequisites, ["Test Hero and Test Mage in the party."]);
  assert.equal(village.steps.length, 3);
  assert.equal(
    village.steps[1],
    "In the cellar, RUN from the Cave Wisp. The left path holds a chest.",
  );
  assert.equal(
    village.steps[2],
    "The cellar continues past a broken bridge. Then it forks beside a test torch.",
  );
  assert.deepEqual(village.tips, [
    "Cave Wisps in the cellar are very tough; it is recommended to run from them.",
    "The Moss Pup is not dangerous unless it calls a friend.",
    "Test Chieftain waits for a challenger.",
  ]);
  assert.ok(!village.tips.includes("This afterword must not become a tip."));
  assert.equal(village.previous, "Test Field & Test Gate");
  assert.equal(village.next, "Test Tower");
  assert.equal(village.url, "https://www.ludo.guide/guide/final-fantasy-v/test-village");
});

void test("ludo reads numbered monster rows with elements, drops and blue magic", () => {
  const [pup, wisp, hopper] = village.monsters;
  assert.ok(pup && wisp && hopper);
  assert.deepEqual(
    {
      book: pup.book,
      name: pup.name,
      area: pup.area,
      level: pup.level,
      hp: pup.hp,
      weak: pup.weak,
      absorb: pup.absorb,
      immune: pup.immune,
      steal: pup.steal,
      drop: pup.drop,
      blue: pup.blue,
    },
    {
      book: 1,
      name: "Moss Pup",
      area: "Test Cavern",
      level: 3,
      hp: 24,
      weak: ["Fire"],
      absorb: ["Water"],
      immune: ["Lightning", "Holy"],
      steal: "Test Herb",
      drop: "Soft Stone",
      blue: "",
    },
  );
  assert.equal(
    pup.row,
    "001 Moss Pup (Level 3, HP 24, Steal: Test Herb, Drop: Soft Stone, Weak: Fire, Absorb: Water, Immune: Lightning, Null: Holy)",
  );
  assert.deepEqual(wisp.weak, []);
  assert.equal(wisp.blue, "Test Spark");
  assert.equal(wisp.steal, "Test Tonic");
  assert.equal(wisp.drop, "Echo Shard");
  assert.equal(hopper.steal, "Test Herb, Elixir");
  assert.equal(hopper.drop, "Test Fang");
  assert.deepEqual(hopper.weak, ["Ice", "Water"]);
});

void test("ludo keeps boss and item areas", () => {
  assert.deepEqual(village.bosses, {
    "Test Cavern": ["Test Chieftain, Twin Sentinels"],
  });
  assert.deepEqual(village.items, {
    "Test Cavern": ["Test Shield (Chest)", "Test Ring (Hidden)"],
  });
});

void test("ludo strips scripts, styles and comments from the page text", () => {
  const lines = textLines(villageHtmlForTest());
  assert.ok(!lines.some((line) => line.includes("hiddenScript")));
  assert.ok(!lines.some((line) => line.includes("hidden-style")));
  assert.ok(!lines.some((line) => line.includes("this comment")));
  assert.equal(lines[0], "Test Village");
});

function villageHtmlForTest(): string {
  return [
    "<html><head><title>Test Village</title>",
    "<style>.hidden-style { color: red; }</style>",
    '<script>const hiddenScript = "no";</script>',
    "</head><body><!-- this comment is hidden -->",
    "<h1>Test Village</h1><div>Visible text.</div></body></html>",
  ].join("\n");
}

void test("several numbered monster rows may share one walkthrough line", async () => {
  const cavern = parse("test-cavern", await fixture("ludo", "test-cavern.html"));
  assert.deepEqual(
    cavern.monsters.map((monster) => monster.name),
    ["Ash Bat", "Gloom Toad", "Iron Shell", "Test Behemoth"],
  );
  const bat = cavern.monsters[0];
  const toad = cavern.monsters[1];
  const shell = cavern.monsters[2];
  assert.ok(bat && toad && shell);
  assert.equal(bat.book, 10);
  assert.equal(bat.level, 9);
  assert.deepEqual(toad.weak, ["Fire"]);
  assert.equal(toad.blue, "Test Croak");
  assert.deepEqual(shell.absorb, ["Water"]);
  assert.deepEqual(shell.immune, ["Earth"]);
  assert.deepEqual(cavern.bosses, { "Test Cavern": ["Test Behemoth"] });
});

void test("a boss named only in prose gets its weakness sentence", async () => {
  const cavern = parse("test-cavern", await fixture("ludo", "test-cavern.html"));
  const boss = cavern.monsters.find((monster) => monster.name === "Test Behemoth");
  assert.ok(boss);
  assert.equal(boss.book, 0);
  assert.deepEqual(boss.weak, ["Ice", "Water", "Wind"]);
  assert.match(boss.row, /weaknesses are Ice, Water, and Wind/);
});

void test("attributesOf handles weak, absorb, immune and null lists", () => {
  assert.deepEqual(attributesOf("Weak: Fire, Ice. Absorb: Water. Immune: Earth. Null: Holy."), {
    weak: ["Fire", "Ice"],
    absorb: ["Water"],
    immune: ["Earth", "Holy"],
  });
  assert.deepEqual(attributesOf("Weak to nothing"), { weak: [], absorb: [], immune: [] });
  assert.deepEqual(attributesOf("Weak: extit{Fire}"), {
    weak: ["Fire"],
    absorb: [],
    immune: [],
  });
});

void test("parseMonster reads one row and returns null for prose", () => {
  const monster = parseMonster("005 Test Slime (Level 2, HP 12, Steal: Test Herb)", "Test Cave");
  assert.ok(monster);
  assert.equal(monster.name, "Test Slime");
  assert.equal(monster.level, 2);
  assert.equal(parseMonster("Just prose about a cave.", "Test Cave"), null);
  assert.equal(monstersIn("No rows here.", "Test Cave").length, 0);
});

void test("ludo slugs keep the index order without about or duplicates", async () => {
  assert.deepEqual(slugs(await fixture("ludo", "index.html")), ["test-village", "test-cavern"]);
});

void test("asDict is a deep copy", () => {
  const copy = asDict(village);
  const first = copy.monsters[0];
  assert.ok(first);
  first.weak.push("Earth");
  assert.deepEqual(village.monsters[0]?.weak, ["Fire"]);
  copy.bosses["Test Cavern"]?.push("Another Boss");
  assert.deepEqual(village.bosses, { "Test Cavern": ["Test Chieftain, Twin Sentinels"] });
});

void test("unescapeHtml decodes named, decimal and hexadecimal entities", () => {
  assert.equal(unescapeHtml("A &amp; B &#65; &#x42; &unknown;"), "A & B A B &unknown;");
});
