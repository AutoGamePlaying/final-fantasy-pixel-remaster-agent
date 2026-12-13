import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import type { GameData, GameItemDetails } from "../../../src/data/index.ts";
import { createGameClient } from "../../../src/io/index.ts";
import { parseMenu, parseSaveUi } from "../../../src/io/replies/index.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { PartyMemberState } from "../../../src/io/sim/types.ts";
import { optimizeEquipment, saveGame } from "../../../src/skills/index.ts";
import { repositoryAndData, simIO, stateAt, testParty } from "./field-helpers.ts";

void test("saveGame saves at a save point, writes slot 20 and keeps a state snapshot", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(2, [3, 3]);
  state.addItem(20, 1);
  const io = simIO(state, repository);

  assert.equal(await saveGame(io), "已存到 20 号位(第 1 次存档)");
  const snapshot = state.snapshot();
  assert.equal(snapshot.saves, 1);
  const saved = snapshot.savedGame;
  assert.ok(saved);
  assert.equal(saved.slot, 20);
  assert.equal(saved.state.scene, "free");
  assert.deepEqual(saved.state.position.cell, [3, 3]);
  assert.deepEqual(saved.state.items, [{ itemId: 20, count: 1 }]);

  assert.equal(await saveGame(io), "已存到 20 号位(第 2 次存档)");
  assert.equal(state.snapshot().saves, 2);
});

void test("Save is grey away from save points and saveGame refuses to write", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(4, [1, 1]);
  const io = simIO(state, repository);
  await io.send("keys", { keys: ["Tab"] });

  const menu = parseMenu(await io.query("menu"));
  assert.equal(menu.open, true);
  assert.equal(menu.commands.find((command) => command.id === "Save")?.enabled, false);
  await io.send("leave");
  await assert.rejects(saveGame(io), /这里不能存档/);
  assert.equal(state.snapshot().savedGame, null);
});

void test("confirming another save slot throws instead of writing it", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(2, [3, 3]);
  const io = simIO(state, repository);
  await io.send("keys", { keys: ["Tab", "Down*9", "Enter"] });
  assert.equal(parseSaveUi(await io.query("saveui")).current, 21);

  await assert.rejects(io.send("keys", { keys: ["Enter"] }), /拒绝确认/);
  assert.equal(state.snapshot().saves, 0);
  assert.equal(state.snapshot().savedGame, null);
});

void test("sample follows the bridge from Player to Menu and back", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(2, [3, 3]);
  const io = simIO(state, repository);
  const client = createGameClient(io);
  assert.equal((await client.sample()).scene?.state, "Player");

  await io.send("keys", { keys: ["Tab"] });
  assert.equal((await client.sample()).scene?.state, "Menu");
  assert.equal(parseMenu(await io.query("menu")).open, true);

  await io.send("leave");
  assert.equal((await client.sample()).scene?.state, "Player");
  assert.equal(parseMenu(await io.query("menu")).open, false);
});

interface EquipmentWorld {
  readonly state: GameState;
  readonly io: ReturnType<typeof createSimGameIO>;
}

async function equipmentWorld(t: test.TestContext): Promise<EquipmentWorld> {
  const { data } = await repositoryAndData();
  const temporary = await mkdtemp(join(tmpdir(), "ffpr-sim-equipment-"));
  const previousExport = process.env.FFPR_GAME_EXPORT;
  t.after(async () => {
    if (previousExport === undefined) delete process.env.FFPR_GAME_EXPORT;
    else process.env.FFPR_GAME_EXPORT = previousExport;
    await rm(temporary, { recursive: true, force: true });
  });
  const exportDir = join(temporary, "ff1", "export");
  const master = join(exportDir, "Data", "Master");
  await mkdir(master, { recursive: true });
  await Promise.all([
    writeFile(
      join(exportDir, "manifest.json"),
      `${JSON.stringify(
        {
          tool: "ffpr-export",
          toolVersion: "0.0.0-test",
          command: "export",
          status: "completed",
          game: { id: "ff1" },
          steamBuildId: "test-build-1",
          failures: [],
        },
        null,
        2,
      )}\n`,
    ),
    writeFile(
      join(master, "weapon.csv"),
      "id,equip_job_group_id,parts_group_id,attack\n" + "1,1,1,5\n" + "2,1,1,10\n" + "3,2,1,20\n",
    ),
    writeFile(join(master, "armor.csv"), "id,equip_job_group_id,parts_group_id,defense\n"),
    writeFile(join(master, "job.csv"), "id,mes_id_name\n1,自由人\n"),
    writeFile(join(master, "job_group.csv"), "id,job1_accept\n1,1\n2,0\n"),
    writeFile(
      join(master, "parts_group.csv"),
      "id,equip1_possible,equip2_possible,equip3_possible,equip4_possible,equip5_possible\n" +
        "1,1,1,0,0,0\n",
    ),
  ]);
  const original = data.items.find((item) => item.id === 20);
  assert.ok(original);
  const stronger = testWeapon(original, 21, 2, "测试强剑");
  const prohibited = testWeapon(original, 22, 3, "测试禁剑");
  const itemIndex = new Map(data.indexes.items);
  itemIndex.set(21, [stronger]);
  itemIndex.set(22, [prohibited]);
  const equipmentData: GameData = {
    ...data,
    items: [...data.items, stronger, prohibited],
    indexes: { ...data.indexes, items: itemIndex },
  };
  process.env.FFPR_GAME_EXPORT = temporary;
  const baseMember = testParty()[0];
  assert.ok(baseMember);
  const member: PartyMemberState = {
    ...baseMember,
    name: "测试勇者",
    equipment: [{ slot: "Weapon", itemId: 20 }],
  };
  const state = new GameState({
    position: { mapId: 5, cell: [1, 1], layer: 1, facing: "Right" },
    party: [member],
    items: [
      { itemId: 21, count: 1 },
      { itemId: 22, count: 1 },
    ],
  });
  return { state, io: createSimGameIO(state, new GameRepository(equipmentData)) };
}

function testWeapon(
  original: GameItemDetails,
  id: number,
  typeValue: number,
  name: string,
): GameItemDetails {
  return {
    ...original,
    id,
    typeValue,
    names: { ja: name, en: name, zhc: name },
  };
}

void test("optimizeEquipment equips a stronger allowed weapon and leaves prohibited gear in the bag", async (t) => {
  const { state, io } = await equipmentWorld(t);
  assert.equal(await optimizeEquipment(io), "最强装备:测试勇者:测试剑→测试强剑");

  const snapshot = state.snapshot();
  assert.deepEqual(snapshot.party[0]?.equipment, [{ slot: "Weapon", itemId: 21 }]);
  assert.deepEqual(snapshot.items, [
    { itemId: 20, count: 1 },
    { itemId: 22, count: 1 },
  ]);
  assert.equal(await optimizeEquipment(io), "最强装备:测试勇者:没有更好的");
  assert.deepEqual(state.snapshot().party[0]?.equipment, [{ slot: "Weapon", itemId: 21 }]);
});

void test("manual equipment selection equips the highlighted candidate", async (t) => {
  const { state, io } = await equipmentWorld(t);
  await io.send("keys", {
    keys: ["Tab", "Down*2", "Enter", "Enter", "Enter", "Enter", "Enter"],
  });

  assert.deepEqual(state.snapshot().party[0]?.equipment, [{ slot: "Weapon", itemId: 21 }]);
  assert.deepEqual(state.snapshot().items, [
    { itemId: 20, count: 1 },
    { itemId: 22, count: 1 },
  ]);
});
