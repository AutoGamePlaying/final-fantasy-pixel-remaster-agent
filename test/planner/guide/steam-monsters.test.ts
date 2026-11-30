import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { Guide } from "../../../src/planner/guide/kb.ts";
import { steamAreaTables } from "../../../src/planner/guide/steam-monsters.ts";
import { bestiary, sections } from "../../../src/planner/guide/steam.ts";

const FIXTURES = join(import.meta.dirname, "..", "..", "fixtures", "planner", "guide");

async function fixture(...parts: readonly string[]): Promise<string> {
  return readFile(join(FIXTURES, ...parts), "utf8");
}

const walkthrough = sections(await fixture("steam", "walkthrough.html"));
const guide = new Guide(walkthrough, bestiary(await fixture("steam", "bestiary.html")));
const tables = steamAreaTables(guide);

void test("steam area tables read stats, blue magic and the section source", () => {
  assert.equal(tables.length, 2);
  const cave = tables[0];
  assert.ok(cave);
  assert.equal(cave.area, "TEST CAVERN");
  assert.equal(cave.section, "Test Cave");
  assert.deepEqual(cave.source, { kind: "guide", ref: "steam:Test Cave" });
  assert.deepEqual(cave.monsters, [
    {
      area: "TEST CAVERN",
      book: 1,
      name: "Moss Pup",
      hp: 24,
      mp: 4,
      gil: 6,
      exp: 3,
      blueMagic: ["Test Spark", "Test Ward"],
      source: { kind: "guide", ref: "steam:Test Cave" },
    },
    {
      area: "TEST CAVERN",
      book: 2,
      name: "Cave Wisp",
      hp: 40,
      mp: 12,
      gil: 9,
      exp: 5,
      blueMagic: [],
      source: { kind: "guide", ref: "steam:Test Cave" },
    },
  ]);
});

void test("a BESTIARY marker with an AREA suffix loses the suffix", () => {
  const field = tables[1];
  assert.ok(field);
  assert.equal(field.area, "TEST FIELD");
  assert.equal(field.section, "Test Village");
  assert.deepEqual(
    field.monsters.map((monster) => monster.name),
    ["Stone Hopper"],
  );
});

void test("no guide means no area tables", () => {
  assert.deepEqual(steamAreaTables(null), []);
});

void test("a malformed row ends the table instead of inventing stats", () => {
  const page = [
    '<div class="subSectionTitle">Test Cave</div>',
    "<div>BESTIARY:\u3164TEST CAVERN<br>",
    "ID<br>MONSTER<br>HP<br>MP<br>GIL<br>EXP<br>",
    "001<br>Moss Pup<br>not-a-number<br>4<br>6<br>3<br>",
    "Prose after the table.</div>",
  ].join("");
  const parsed = new Guide(sections(page), new Map());
  assert.deepEqual(steamAreaTables(parsed), []);
});

void test("filler characters around the marker and a name are ignored", () => {
  const page = [
    '<div class="subSectionTitle">Test Cave</div>',
    "<div>BESTIARY:\u3164TEST CAVERN<br>",
    "ID<br>MONSTER<br>HP<br>MP<br>GIL<br>EXP<br>",
    "001<br>Moss\u3164Pup<br>24<br>4<br>6<br>3<br>",
    "End.</div>",
  ].join("");
  const parsed = new Guide(sections(page), new Map());
  const [table] = steamAreaTables(parsed);
  assert.ok(table);
  assert.equal(table.area, "TEST CAVERN");
  assert.equal(table.monsters[0]?.name, "Moss Pup");
});
