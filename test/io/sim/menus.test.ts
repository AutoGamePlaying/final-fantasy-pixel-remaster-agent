import assert from "node:assert/strict";
import test from "node:test";
import {
  buildFlagGraph,
  type FlagGraph,
  type GameData,
  type ScriptFile,
} from "../../../src/data/index.ts";
import {
  parseItems,
  parseMenu,
  parseSample,
  parseSaveUi,
  parseShop,
  parseTextInput,
} from "../../../src/io/replies/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { runStation } from "../../../src/runner/station/index.ts";
import { buy, gearReport, saveGame, sell } from "../../../src/skills/index.ts";
import { MemoryLog, segment, station, stationContext } from "../../runner/station/helpers.ts";
import { repositoryAndData, simIO, stateAt } from "./field-helpers.ts";

const EMPTY_GRAPH: FlagGraph = { nodes: [], edges: [], bindings: [], issues: [], layerStats: [] };

async function shopWorld(graph: FlagGraph = EMPTY_GRAPH) {
  const { repository, data } = await repositoryAndData();
  const state = stateAt(2, [3, 2], { facing: "Up" });
  const io = simIO(state, repository, { graph });
  return { io, state, data };
}

async function openItemShop(graph: FlagGraph = EMPTY_GRAPH) {
  const world = await shopWorld(graph);
  await world.io.send("keys", { keys: ["Enter"] });
  return world;
}

function scriptedShopGraph(data: GameData): FlagGraph {
  const name = "sc_e_shop";
  const script: ScriptFile = {
    name,
    aliases: [name],
    source: "disk",
    location: `test/${name}.json`,
    value: {
      Name: name,
      Segments: [{ Label: "Main", EntryPoint: 0, Count: 2 }],
      Mnemonics: [
        {
          label: "Main",
          mnemonic: "SysCall",
          type: 1,
          operands: { iValues: [], rValues: [], sValues: ["テスト：武器屋"] },
        },
        {
          label: "",
          mnemonic: "Exit",
          type: 1,
          operands: { iValues: [], rValues: [], sValues: [] },
        },
      ],
    },
  };
  return buildFlagGraph(
    data.maps,
    { files: [script], byName: new Map([[name, [script]]]) },
    new Map([[77, name]]),
  );
}

void test("menu, shop, saveui and textinput all report their real closed shapes", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(5, [1, 1]), repository);

  assert.equal(parseMenu(await io.query("menu")).open, false);
  assert.equal(parseShop(await io.query("shop")).open, false);
  assert.equal(parseSaveUi(await io.query("saveui")).open, false);
  assert.equal(parseTextInput(await io.query("textinput")).open, false);
});

void test("buying through skills/menu fails because the shop is not open", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  await assert.rejects(buy(io, "测试药水"), /商店没有打开/);
  await assert.rejects(gearReport(io), /商店没有打开/);
  assert.equal(state.snapshot().money, 100);
});

void test("a clerk opens the data shop and buying two items spends gil and fills the bag", async () => {
  const { io, state } = await openItemShop();
  const opened = parseShop(await io.query("shop"));
  assert.equal(opened.open, true);
  assert.equal(opened.state, "SelectCommand");
  assert.deepEqual(opened.commands, ["Buy", "Sell", "Equipment", "Back"]);
  assert.deepEqual(
    opened.products.map((product) => [product.id, product.name, product.buy, product.type]),
    [[10, "测试药水", 30, "Item"]],
  );
  assert.equal(parseSample(await io.query("sample")).scene?.state, "Shop");

  assert.match(await buy(io, "测试药水", 2), /花了 60,剩 40/u);
  assert.equal(state.snapshot().money, 40);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 2);
  assert.deepEqual(
    parseItems(await io.query("items")).normal.map((row) => [row.name, row.count]),
    [["测试药水", 2]],
  );
  const after = parseShop(await io.query("shop"));
  assert.equal(after.state, "SelectProduct");
  assert.equal(after.trade, null);
});

void test("an unaffordable purchase changes neither gil nor the bag", async () => {
  const { io, state } = await openItemShop();

  await assert.rejects(buy(io, "测试药水", 4), /钱不够:测试药水×4 要 120,只有 100/u);
  assert.equal(state.snapshot().money, 100);
  assert.equal(state.snapshot().items.length, 0);
});

void test("a full stack cannot open the quantity window or take more money", async () => {
  const { io, state } = await openItemShop();
  state.addItem(10, 99);

  await assert.rejects(buy(io, "测试药水"), /买不了/u);
  assert.equal(state.snapshot().money, 100);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 99);
  const shop = parseShop(await io.query("shop"));
  assert.equal(shop.state, "SelectProduct");
  assert.equal(shop.trade, null);
});

void test("selling reports the unimplemented real-machine flow instead of inventing a sale", async () => {
  const { io, state } = await openItemShop();
  state.addItem(10, 1);

  await assert.rejects(sell(io, "测试药水"), /假游戏还没实现卖/u);
  assert.equal(state.snapshot().money, 100);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 1);
});

void test("a SysCall shop pauses its script and leaving the shop resumes to the field", async () => {
  const { data } = await repositoryAndData();
  const { io, state } = await openItemShop(scriptedShopGraph(data));

  assert.equal(parseShop(await io.query("shop")).open, true);
  assert.equal(state.snapshot().scene, "shop");
  await io.send("leave");
  assert.equal(parseShop(await io.query("shop")).open, false);
  assert.equal(state.snapshot().scene, "free");
});

void test("a runner buy station opens the clerk shop and completes on the fake game", async () => {
  const { io, state, data } = await shopWorld();
  const log = new MemoryLog();
  const plan = station(
    0,
    "buy",
    { kind: "shop", shopId: 100 },
    {
      items: [{ item: "测试药水", count: 2 }],
    },
  );
  const context = stationContext(io, data, log, segment([plan]), { graph: EMPTY_GRAPH });

  const result = await runStation(context, plan);
  assert.equal(result.kind, "done", result.kind === "failed" ? result.detail : "");
  assert.ok(result.evidence.some((row) => row.kind === "buy"));
  assert.ok(result.evidence.some((row) => row.kind === "item"));
  assert.equal(state.snapshot().money, 40);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 2);
  assert.equal(state.snapshot().scene, "free");
});

void test("Save is grey where neither free saving nor a save point is available", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(4, [1, 1]);
  const io = simIO(state, repository);
  await io.send("keys", { keys: ["Tab"] });
  const menu = parseMenu(await io.query("menu"));
  assert.equal(menu.commands.find((command) => command.id === "Save")?.enabled, false);
  await io.send("leave");

  await assert.rejects(saveGame(io), /这里不能存档/);
  assert.equal(state.snapshot().savedGame, null);
});

void test("saveGame writes slot 20 on a save point without free map saving", async () => {
  const { data } = await repositoryAndData();
  const maps = data.maps.map((map) => (map.id === 2 ? { ...map, saveAvailable: false } : map));
  const indexMaps = new Map(
    [...data.indexes.maps].map(([mapId, rows]) => [
      mapId,
      rows.map((row) => (row.id === 2 ? { ...row, saveAvailable: false } : row)),
    ]),
  );
  const repository = new GameRepository({
    ...data,
    maps,
    indexes: { ...data.indexes, maps: indexMaps },
  });
  const state = stateAt(2, [3, 3]);
  const io = simIO(state, repository);

  assert.equal(await saveGame(io), "已存到 20 号位(第 1 次存档)");
  assert.equal(state.snapshot().savedGame?.slot, 20);
});

void test("the field menu lists the real game's full command bar", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(4, [1, 1]), repository);
  await io.send("keys", { keys: ["Tab"] });

  const menu = parseMenu(await io.query("menu"));
  assert.deepEqual(
    menu.commands.map((command) => [command.id, command.name, command.enabled]),
    [
      ["Item", "道具", true],
      ["Magic", "魔法", true],
      ["Equipment", "装备", true],
      ["Job", "职业", false],
      ["Ability", "能力", false],
      ["Status", "状态", true],
      ["Sort", "队形", true],
      ["Config", "设定", true],
      ["Interruption", "中断", true],
      ["Save", "保存", false],
      ["Load", "读取", true],
    ],
  );
});

void test("choosing a command the fake game has not implemented reports it by name", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(4, [1, 1]), repository);

  await assert.rejects(
    io.send("keys", { keys: ["Tab", "Down*3", "Enter"] }),
    /假游戏还没实现「职业」/,
  );
});
