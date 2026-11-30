import assert from "node:assert/strict";
import test from "node:test";
import {
  buildFlagGraph,
  bossGroupById,
  encounterGroupById,
  type EventTrigger,
  type GameMapFile,
  type ScriptFile,
  type ScriptFileIndex,
} from "../../../src/data/index.ts";
import { parseGameMapFile } from "../../../src/data/export/index.ts";
import { fixtureGameData } from "./helpers.ts";

function instruction(mnemonic: string, iValues: readonly number[] = []) {
  return { mnemonic, type: 1, operands: { iValues, rValues: [], sValues: [] } };
}

function script(name: string, mnemonics: readonly string[]): ScriptFile {
  return {
    name,
    aliases: [name],
    source: "disk",
    location: `Res/Map/Map_TestTown/Map_90010/${name}.json`,
    value: {
      Name: name,
      Segments: [{ Label: "Main", EntryPoint: 0, Count: mnemonics.length }],
      Mnemonics: mnemonics.map((mnemonic) =>
        mnemonic === "EncountBoss"
          ? instruction(mnemonic, [441])
          : mnemonic === "Encount"
            ? instruction(mnemonic, [400])
            : instruction(mnemonic),
      ),
    },
  };
}

function scriptIndex(files: readonly ScriptFile[]): ScriptFileIndex {
  const byName = new Map<string, ScriptFile[]>();
  for (const file of files) byName.set(file.name.toLowerCase(), [file]);
  return { files, byName };
}

function event(file: string, name: string, cell: readonly [number, number], scriptId: number) {
  return {
    file,
    name,
    cell,
    rect: { x1: cell[0], y1: cell[1], x2: cell[0], y2: cell[1] },
    scriptId,
    objectType: 10,
    entityId: scriptId,
    encounterGroupId: null,
    monsterIds: null,
    layer: file.replace(/\.json$/u, ""),
    condition: null,
    inline: false,
  };
}

function map(): GameMapFile {
  const parsed = parseGameMapFile({
    id: 90010,
    name: "Map_90010",
    packageName: "Map_TestTown",
    assetName: "map_90010",
    events: [
      event("ev_boss.json", "测试首领", [1, 1], 1),
      event("ev_story.json", "测试剧情战", [2, 2], 2),
      event("ev_plain.json", "测试普通事件", [3, 3], 3),
    ],
  });
  if (parsed === null) throw new Error("测试地图无效");
  return parsed;
}

function graph() {
  return buildFlagGraph(
    [map()],
    scriptIndex([
      script("sc_boss", ["Nop", "EncountBoss", "EncountBoss", "Exit"]),
      script("sc_story", ["Nop", "Encount", "Exit"]),
      script("sc_plain", ["Nop", "Exit"]),
    ]),
    new Map([
      [1, "sc_boss"],
      [2, "sc_story"],
      [3, "sc_plain"],
    ]),
  );
}

function events(data: Awaited<ReturnType<typeof fixtureGameData>>): EventTrigger[] {
  return data.maps.flatMap((entry) => entry.events);
}

void test("脚本里的 EncountBoss 组即使不在随机遇敌表里也能查到编组和怪物名", async () => {
  const data = await fixtureGameData();
  const built = graph();
  const group = encounterGroupById(data, 441, built);
  assert.equal(group.reason, null);
  const value = group.value;
  assert.ok(value);
  assert.deepEqual(value.monsterIds, [50]);
  assert.deepEqual(value.monsterNames, ["测试怪"]);
  assert.equal(value.rows.length, 0);
  assert.equal(value.boss, true);
  const origin = value.origins?.[0];
  assert.ok(origin);
  assert.equal(origin.kind, "event");
  assert.equal(origin.boss, true);
  assert.equal(origin.mapId, 90010);
  assert.equal(origin.objectName, "测试首领");
  assert.equal(origin.scriptName, "sc_boss");
  assert.equal(
    events(data).some((event) => event.encounterGroupId === 441),
    false,
  );
});

void test("bossGroupById 接受 EncountBoss，拒绝剧情战 Encount", async () => {
  const data = await fixtureGameData();
  const built = graph();
  assert.equal(bossGroupById(data, 441, built).value?.groupId, 441);
  const story = encounterGroupById(data, 400, built);
  assert.ok(story.value);
  assert.equal(story.value.boss, false);
  assert.equal(bossGroupById(data, 400, built).value, undefined);
  assert.match(bossGroupById(data, 400, built).reason ?? "", /不是由 EncountBoss 触发/);
});

void test("随机遇敌组仍按遇敌表的怪物列表返回，并标明来源", async () => {
  const data = await fixtureGameData();
  const built = graph();
  const group = encounterGroupById(data, 700, built);
  const value = group.value;
  assert.ok(value);
  assert.deepEqual(value.monsterIds, [50, 50]);
  assert.deepEqual(value.monsterNames, ["测试怪", "测试怪"]);
  assert.equal(value.boss, false);
  assert.equal(value.origins?.[0]?.kind, "random");
  assert.equal(bossGroupById(data, 700, built).value, undefined);
});

void test("没有旗标图时不猜首领，也不把不存在的组当成空编组", async () => {
  const data = await fixtureGameData();
  const noGraph = bossGroupById(data, 441, null);
  assert.equal(noGraph.value, undefined);
  assert.match(noGraph.reason ?? "", /没有找到遇敌组 441/);
  assert.match(bossGroupById(data, 700, null).reason ?? "", /没有提供旗标图/);
  assert.equal(encounterGroupById(data, 999, graph()).value, undefined);
  assert.match(encounterGroupById(data, 999, graph()).reason ?? "", /没有找到遇敌组 999/);
});
