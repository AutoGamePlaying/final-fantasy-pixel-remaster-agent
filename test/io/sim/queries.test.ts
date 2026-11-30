import assert from "node:assert/strict";
import test from "node:test";
import {
  parseAchievements,
  parseBestiary,
  parseBlueMagic,
  parseConfig,
  parseEncounters,
  parseGameover,
  parseItems,
  parseMonsters,
  parseSample,
  parseScenarioFlags,
  parseTreasureFlags,
} from "../../../src/io/replies/index.ts";
import { isRecord } from "../../../src/shared/index.ts";
import { fixtureStartState } from "./helpers.ts";
import { repositoryAndData, simIO, stateAt } from "./field-helpers.ts";

async function startIO(): Promise<{
  readonly io: ReturnType<typeof simIO>;
  readonly state: Awaited<ReturnType<typeof fixtureStartState>>;
}> {
  const { repository } = await repositoryAndData();
  const state = await fixtureStartState();
  return { io: simIO(state, repository), state };
}

void test("sample reports user, party, field and the unread sections", async () => {
  const { io } = await startIO();
  const sample = parseSample(await io.query("sample"));

  assert.equal(sample.scene?.state, "Player");
  assert.ok(sample.user);
  assert.equal(sample.user.mapId, 1);
  // 11-24 live: sample.user.area is the map's message key; the numeric id stays in areaId.
  assert.equal(sample.user.area, "TEST_WORLD");
  assert.equal(sample.user.areaId, 30);
  assert.equal(sample.user.areaText, "测试世界");
  assert.equal(sample.user.gil, 500);
  assert.equal(sample.user.wins, 0);
  assert.equal(sample.user.escapes, 0);
  assert.equal(sample.user.chests, 1);
  assert.ok(sample.field);
  assert.deepEqual(sample.field.cell, [2, 2]);
  assert.equal(sample.field.moveState, "Chocobo");
  const member = sample.party[0];
  assert.ok(member);
  assert.equal(member.name, "测试勇者");
  assert.equal(member.jobName, "自由人");
  assert.deepEqual(member.abilities, []);
  assert.equal(sample.dialog, null);
  assert.equal(sample.choice, null);
  assert.equal(sample.battle, null);
  assert.equal(sample.timer, null);
  assert.equal(sample.gameover, null);
});

void test("items lists ordinary stacks with counts from the bag", async () => {
  const { io } = await startIO();
  const items = parseItems(await io.query("items"));

  assert.deepEqual(
    items.normal.map((row) => [row.name, row.count]),
    [
      ["测试药水", 1],
      ["测试剑", 2],
    ],
  );
  assert.deepEqual(items.important, []);
});

void test("encounters returns the current map's own rows in data order", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const first = parseEncounters(await io.query("encounters"));
  const second = parseEncounters(await io.query("encounters"));

  assert.equal(first.enabled, true);
  assert.equal(first.parties.length, 2);
  assert.deepEqual(
    first.parties.map((party) => [party.id, party.rate]),
    [
      [703, 50],
      [704, 50],
    ],
  );
  assert.deepEqual(
    first.parties.map((party) => party.monsters.map((monster) => monster.name)),
    [["测试怪"], ["测试怪影"]],
  );
  assert.deepEqual(first.map?.setIds, [703, 704]);
  assert.deepEqual(second, first);
});

void test("area rows of the map's area do not become that map's encounters", async () => {
  const { repository } = await repositoryAndData();
  // Map 2 is in area 20, which has area rows; without its own monster_set_id table it must not
  // inherit them (11-23 task 62: Tule village rolled the world-map sea table this way).
  const io = simIO(stateAt(2, [1, 1]), repository);

  const encounters = parseEncounters(await io.query("encounters"));
  assert.equal(encounters.parties.length, 0);
  assert.deepEqual(encounters.map?.setIds, []);
});

void test("bestiary lists the static monster rows by book number", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(1, [2, 2], { layer: 0 }), repository);

  const rows = parseBestiary(await io.query("bestiary"));
  assert.deepEqual(
    rows.map((row) => [row.group, row.monster, row.name]),
    [
      [500, 50, "测试怪"],
      [501, 51, "测试怪影"],
    ],
  );
});

void test("achievements reads gil, battles and bestiary progress from state", async () => {
  const { io } = await startIO();
  const achievements = parseAchievements(await io.query("achievements"));

  assert.deepEqual(achievements.defs, []);
  assert.equal(achievements.account, null);
  assert.ok(achievements.save);
  assert.equal(achievements.save.gil, 500);
  assert.equal(achievements.save.battles, 0);
  assert.equal(achievements.save.chests, 1);
  assert.equal(achievements.save.treasure, null);
  assert.ok(achievements.bestiary);
  assert.deepEqual(
    achievements.bestiary.entries.map((entry) => [entry.number, entry.registered]),
    [
      [500, true],
      [501, false],
    ],
  );
});

void test("treasureflags reports known chest flags with the opened one true", async () => {
  const { io } = await startIO();
  const flags = parseTreasureFlags(await io.query("treasureflags"));

  assert.equal(flags.ready, true);
  assert.equal(flags.total, 2);
  assert.equal(flags.flags.get(11), true);
  assert.equal(flags.flags.get(12), false);
});

void test("scenarioflags returns every flag and variable slot, with unset entries as zero", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  state.setFlag("ScenarioFlag1", 7, 1);
  state.setVariable("MapLocalVariable", 3, 12);
  const io = simIO(state, repository);

  const reply = await io.query("scenarioflags");
  const scenario = parseScenarioFlags(reply);
  assert.equal(scenario.ready, true);
  assert.equal(scenario.total, 2048);
  assert.equal(Object.keys(scenario.flags).length, 2048);
  assert.equal(scenario.flags["ScenarioFlag1[7]"], 1);
  assert.equal(scenario.flags["ScenarioFlag1[8]"], 0);
  assert.equal(scenario.flags["ScenarioFlag4[511]"], 0);
  assert.deepEqual(scenario.banks.ScenarioFlag1, [7]);
  assert.deepEqual(scenario.banks.ScenarioFlag2, []);
  assert.equal(Object.keys(scenario.variables).length, 1024);
  assert.equal(scenario.variableTotal, 1024);
  assert.equal(scenario.variables["MapLocalVariable[3]"], 12);
  assert.equal(scenario.variables["ScenarioVariable[0]"], 0);

  const body = reply.scenarioflags;
  assert.ok(isRecord(body) && isRecord(body.banks));
  assert.deepEqual(body.banks.ScenarioFlag1, [7]);
  assert.deepEqual(body.banks.ScenarioFlag2, []);
  assert.deepEqual(body.banks.ScenarioFlag3, []);
  assert.deepEqual(body.banks.ScenarioFlag4, []);
  assert.equal(body.variableTotal, 1024);
});

void test("bluemagic lists blue spells and the ones the party learned", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  state.updatePartyMember("测试勇者", { skills: ["测试青魔法"] });
  const io = simIO(state, repository);

  const blue = parseBlueMagic(await io.query("bluemagic"));
  assert.deepEqual(blue.all, [{ id: 901, name: "测试青魔法", learnedBy: null }]);
  assert.deepEqual(blue.learned, [{ id: 901, name: "测试青魔法" }]);
});

void test("monsters returns the static table with data-backed rewards and drops", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(5, [1, 1]), repository);
  const monsters = parseMonsters(await io.query("monsters"));

  assert.deepEqual(
    monsters.map((monster) => [monster.number, monster.name, monster.exp, monster.gil]),
    [
      [500, "测试怪", 30, 15],
      [501, "测试怪影", 40, 20],
    ],
  );
  const first = monsters[0];
  const second = monsters[1];
  assert.ok(first);
  assert.ok(second);
  assert.deepEqual(first.drops, ["测试药水"]);
  assert.deepEqual(second.steals, ["测试剑"]);
  assert.deepEqual(first.attributes, [{ id: null, name: "火", type: 1 }]);
});

void test("config is the fixed wait-mode configuration", async () => {
  const { io } = await startIO();
  const config = parseConfig(await io.query("config"));

  assert.ok(config);
  assert.equal(config.battleMode, "wait");
  assert.equal(config.isCursorMemory, true);
  assert.equal(config.battleAuto, null);
});

void test("gameover follows the state's scene", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  assert.equal(parseGameover(await io.query("gameover")).open, false);
  state.setScene("gameOver");
  const open = parseGameover(await io.query("gameover"));
  assert.equal(open.open, true);
  assert.equal(open.prompt, "to-title");
});

void test("a zero-skill member sends [] but an unreadable list still parses as null", async () => {
  const { io } = await startIO();
  const sample = parseSample(await io.query("sample"));
  assert.deepEqual(sample.party[0]?.abilities, []);

  const unreadable = parseSample({
    ok: true,
    sample: { party: [{ name: "测试勇者", abilities: null }] },
  });
  assert.equal(unreadable.party[0]?.abilities, null);
});
