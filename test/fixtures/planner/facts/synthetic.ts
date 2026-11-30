/**
 * Hand-made game data, guide cache and flag graph for the chapter-facts tests. Every name,
 * number and reward is invented; nothing here comes from a game file or a walkthrough.
 */

import type {
  EventEffect,
  EventNode,
  GameData,
  GameMap,
  GameMapChest,
  MapExit,
  ScriptEffect,
  ShopDetails,
  EventFlagWrite,
  PathCondition,
} from "../../../../src/data/index.ts";
import { ALWAYS } from "../../../../src/data/index.ts";
import { Guide, type GuideAliasTable } from "../../../../src/planner/guide/index.ts";
import type { SteamSection } from "../../../../src/planner/guide/steam.ts";

const TITLE = (zhc: string | null, en: string | null = null) => ({ zhc, en, ja: null });

function map(input: {
  readonly id: number;
  readonly name: string;
  readonly areaId: number;
  readonly areaName: string;
  readonly title?: { zhc: string | null; en: string | null; ja: string | null } | null;
  readonly areaType?: string;
  readonly chests?: readonly GameMapChest[];
  readonly hiddenItems?: GameMap["hiddenItems"];
  readonly npcs?: GameMap["npcs"];
  readonly events?: GameMap["events"];
  readonly exits?: readonly MapExit[];
  readonly savePoints?: GameMap["savePoints"];
  readonly restorePoints?: GameMap["restorePoints"];
  readonly worldExits?: GameMap["worldExits"];
}): GameMap {
  return {
    id: input.id,
    name: input.name,
    title: input.title ?? null,
    packageName: "Test",
    assetName: "Test",
    titleKey: null,
    areaId: input.areaId,
    areaName: input.areaName,
    areaType: input.areaType ?? "1",
    saveAvailable: true,
    width: 20,
    height: 20,
    chests: input.chests ?? [],
    exits: input.exits ?? [],
    events: input.events ?? [],
    jumps: [],
    npcs: input.npcs ?? [],
    hiddenItems: input.hiddenItems ?? [],
    hiddenItemSkipped: 0,
    savePoints: input.savePoints ?? [],
    restorePoints: input.restorePoints ?? [],
    moveAreas: [],
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    worldExits: input.worldExits ?? [],
  };
}

const exit = (cell: readonly [number, number], toMap: number): MapExit => ({
  cell,
  name: "出口",
  toMap,
  toPoint: null,
  kind: "goto",
});

const chest = (
  cell: readonly [number, number],
  contentId: number,
  flagId: number,
): GameMapChest => ({
  cell,
  name: "宝箱",
  contentId,
  contentNum: 1,
  flagId,
  hidden: false,
});

const hiddenChest = (
  cell: readonly [number, number],
  contentId: number,
  flagId: number,
): GameMapChest => ({
  cell,
  name: "隐藏宝箱",
  contentId,
  contentNum: 1,
  flagId,
  hidden: true,
});

const world = map({
  id: 1,
  name: "Map_90000",
  areaId: 1,
  areaName: "世界地图",
  areaType: "0",
  npcs: [
    {
      cell: [1, 1],
      name: "陆行鸟",
      objectType: 1,
      file: "entity_default.json",
      entityId: 1,
      messageKey: null,
      scriptId: null,
      shopId: null,
    },
  ],
  worldExits: [{ to: 1, point: 1 }],
});
const town = map({
  id: 10,
  name: "Map_90010",
  areaId: 2,
  areaName: "测试镇",
  chests: [chest([2, 3], 1, 1), hiddenChest([8, 8], 4, 9)],
  hiddenItems: [
    { cell: [4, 5], contentId: 2, contentNum: 1, flagId: 2, script: null },
    { cell: [6, 6], contentId: 4, contentNum: 1, flagId: null, script: null },
  ],
  exits: [exit([9, 9], 1)],
  events: [
    {
      file: "entity_default.json",
      name: "测试离开",
      cell: [1, 1],
      rect: { x1: 1, y1: 1, x2: 1, y2: 1 },
      scriptId: 9,
      objectType: 2,
      entityId: 9,
      solid: null,
      encounterGroupId: null,
      monsterIds: null,
      layer: "entity_default",
      condition: null,
      inline: false,
    },
  ],
  worldExits: [{ to: 1, point: 1 }],
});
const inn = map({
  id: 11,
  name: "Map_90011",
  areaId: 2,
  areaName: "测试镇",
  title: TITLE("旅店", "Inn"),
  npcs: [
    {
      cell: [7, 6],
      name: "店主",
      objectType: 1,
      file: "entity_default.json",
      entityId: 2,
      messageKey: null,
      scriptId: null,
      shopId: 500,
    },
  ],
  exits: [exit([1, 1], 10)],
  worldExits: [{ to: 1, point: 1 }],
});
const emptyRoom = map({
  id: 12,
  name: "Map_90012",
  areaId: 2,
  areaName: "测试镇",
  exits: [exit([1, 1], 10)],
});
const cave = map({
  id: 13,
  name: "Map_90020",
  areaId: 3,
  areaName: "测试洞窟",
  title: TITLE("洞窟", "Cave"),
  chests: [chest([5, 5], 3, 3)],
  savePoints: [{ cell: [4, 4], name: "洞窟存档点", objectType: null }],
  restorePoints: [{ cell: [6, 6], name: "回复泉", objectType: null }],
  exits: [exit([9, 9], 14)],
  worldExits: [{ to: 1, point: 1 }],
});
const sanctum = map({
  id: 14,
  name: "Map_90030",
  areaId: 4,
  areaName: "测试神殿",
  savePoints: [{ cell: [3, 4], name: "存档点", objectType: null }],
  exits: [exit([1, 1], 13)],
  worldExits: [{ to: 1, point: 1 }],
});
const nextLand = map({
  id: 15,
  name: "Map_90040",
  areaId: 5,
  areaName: "下一地",
  chests: [chest([2, 2], 4, 4)],
});

const shops: readonly ShopDetails[] = [
  {
    shopId: 500,
    areaName: "别处",
    kind: "Inn",
    products: [
      { itemId: 1, name: "恢复药", price: 30 },
      { itemId: null, name: "住宿", price: 20 },
    ],
    clerks: [{ mapId: 11, cell: [7, 6], file: "entity_default.json", entityId: 2, name: "店主" }],
  },
];

const items: GameData["items"] = [
  {
    id: 1,
    kind: "item",
    typeId: null,
    typeValue: null,
    nameKey: null,
    names: { zhc: "恢复药", en: "Potion", ja: null },
    price: 30,
    cures: [],
    restores: null,
  },
  {
    id: 2,
    kind: "item",
    typeId: null,
    typeValue: null,
    nameKey: null,
    names: { zhc: "帐篷", en: "Tent", ja: null },
    price: 100,
    cures: [],
    restores: null,
  },
  {
    id: 3,
    kind: "item",
    typeId: null,
    typeValue: null,
    nameKey: null,
    names: { zhc: "皮帽", en: "Leather Cap", ja: null },
    price: 50,
    cures: [],
    restores: null,
  },
  {
    id: 4,
    kind: "item",
    typeId: null,
    typeValue: null,
    nameKey: null,
    names: { zhc: "以太", en: "Ether", ja: null },
    price: 120,
    cures: [],
    restores: null,
  },
];

const monsters: GameData["monsters"] = [
  {
    id: 100,
    name: "测试蝙蝠",
    bookId: 3,
    level: 1,
    hp: 10,
    mp: 0,
    weak: [],
    absorb: [],
    nullify: [],
    statusImmune: [],
    drops: [],
    steal: [],
    boss: false,
    scriptId: "100",
    moves: null,
  },
  {
    id: 101,
    name: "测试发光体",
    bookId: 4,
    level: 2,
    hp: 20,
    mp: 5,
    weak: [],
    absorb: [],
    nullify: [],
    statusImmune: [],
    drops: [],
    steal: [],
    boss: false,
    scriptId: "101",
    moves: [{ abilityId: 900, name: "测试闪光", blueMagic: true, conditions: [], rate: null }],
  },
  {
    id: 102,
    name: "测试首领",
    bookId: 9,
    level: 5,
    hp: 100,
    mp: 0,
    weak: ["雷"],
    absorb: [],
    nullify: [],
    statusImmune: [],
    drops: [],
    steal: [],
    boss: true,
    scriptId: "102",
    moves: null,
  },
  {
    id: 103,
    name: "测试海怪",
    bookId: 12,
    level: 20,
    hp: 500,
    mp: 0,
    weak: [],
    absorb: [],
    nullify: [],
    statusImmune: [],
    drops: [],
    steal: [],
    boss: false,
    scriptId: "103",
    moves: null,
  },
];

// The "area" row's areaId 3 deliberately equals the cave map's areaId. Old facts code joined it
// by map area and pulled the level-20 sea monster into the cave; only the map rows may be used.
const encounters: GameData["encounters"] = [
  { scope: "area", mapId: null, areaId: 3, groupId: 700, weight: 1, monsterIds: [103] },
  { scope: "map", mapId: 13, areaId: null, groupId: 701, weight: 1, monsterIds: [100, 101] },
  { scope: "map", mapId: 13, areaId: null, groupId: 900, weight: 1, monsterIds: [102] },
];

// A hand-made world grid: both cells are grid 900 and terrain foot 2, so the bat at area 990
// has a representative cell even though the area's other foot columns are empty.
const worldEncounters: NonNullable<GameData["worldEncounters"]> = {
  maps: new Map([
    [1, { mapId: 1, gridId: 1, width: 2, height: 1, feet: [2, 2], nonEncountAreas: [] }],
  ]),
  grids: new Map([[1, { id: 1, width: 2, height: 1, cells: [900, 900] }]]),
  areas: new Map([
    [
      900,
      {
        id: 990,
        gridNumber: 900,
        feet: [
          {
            foot: 2,
            monsterSetId: 800,
            groups: [{ partyId: 800, weight: 1, monsterIds: [100] }],
          },
        ],
      },
    ],
  ]),
};

const encounterGroups = new Map<number, (typeof encounters)[number][]>();
for (const row of encounters) {
  const rows = encounterGroups.get(row.groupId) ?? [];
  rows.push(row);
  encounterGroups.set(row.groupId, rows);
}

const monsterRows = new Map(monsters.map((row) => [row.id, [row]] as const));
const monsterRowsByBook = new Map<number, (typeof monsters)[number][]>();
for (const row of monsters) {
  if (row.bookId === null) continue;
  const rows = monsterRowsByBook.get(row.bookId) ?? [];
  rows.push(row);
  monsterRowsByBook.set(row.bookId, rows);
}

const maps: readonly GameMap[] = [world, town, inn, emptyRoom, cave, sanctum, nextLand];

export const syntheticData: GameData = {
  game: "ff5",
  summary: { game: "ff5", maps: 7 },
  maps,
  staticMaps: [],
  characters: [],
  characterGrowth: [],
  characterExperience: [],
  events: [],
  npcs: [],
  chests: [],
  hiddenItems: [],
  exits: [],
  points: [],
  savePoints: [],
  restorePoints: [],
  shops,
  monsters,
  encounters,
  worldEncounters,
  items,
  magic: [],
  treasures: [],
  indexes: {
    maps: new Map(maps.map((map) => [map.id, [map]])),
    characters: new Map(),
    events: new Map(),
    npcs: new Map(),
    chests: new Map(),
    hiddenItemsByFlag: new Map(),
    hiddenItemsByCell: new Map(),
    exits: new Map(),
    points: new Map(),
    savePoints: new Map(),
    restorePoints: new Map(),
    objects: new Map(),
    shops: new Map(),
    monsters: monsterRows,
    monstersByBookId: monsterRowsByBook,
    encounterGroups,
    monsterParties: new Map([
      [700, [103]],
      [701, [100, 101]],
      [900, [102]],
    ]),
    items: new Map(),
    monsterRewards: new Map(),
  },
};

const sections: readonly SteamSection[] = [
  { title: "未使用", text: "" },
  {
    title: "Test Start",
    text: "Overworld\nTest Town\nTest Cave\n\nBESTIARY: TEST CAVE\nID\nMONSTER\nHP\nMP\nGIL\nEXP\n003\nTest Bat\n10\n0\n5\n3\nBM: Test Spark",
  },
  { title: "Test Town", text: "Test Town\nRest at the Test Inn." },
  { title: "Test Sanctum", text: "Test Sanctum\nA quiet room." },
  { title: "Next Land", text: "Next Land\nThis is the next chapter." },
];

export const syntheticAliases: GuideAliasTable = {
  "Test Start": ["测试镇"],
  "Test Town": ["测试镇"],
  "Test Cave": ["测试洞窟"],
  "Test Sanctum": ["测试神殿"],
  "Next Land": ["下一地"],
};

export const syntheticGuide = new Guide(
  sections,
  new Map([
    [3, "Test Bat"],
    [4, "Test Glow"],
    [9, "Test Chieftain"],
  ]),
  [],
  [],
  { walkthrough: "测试攻略" },
  (title) => syntheticAliases[title] ?? [],
);

const flag = (index: number, value = true): EventFlagWrite => ({
  flag: "ScenarioFlag1",
  index,
  value,
  path: ALWAYS,
  afterBattle: false,
  scriptName: "test",
});

const effectBase = {
  instructionIndex: 1,
  entryPoint: 0,
  segment: "main",
  path: ALWAYS,
  occurrence: "unconditional" as const,
};

const flagEffect = (index: number, value = true): ScriptEffect => ({
  ...effectBase,
  kind: "flag-write",
  flag: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index },
  value,
});

const battleEffect = (group: number, boss: boolean): ScriptEffect => ({
  ...effectBase,
  kind: "battle",
  group,
  boss,
});

const messageEffect = (key: string): ScriptEffect => ({
  ...effectBase,
  kind: "message",
  key,
  funfare: false,
});

const choiceEffect = (): ScriptEffect => ({
  ...effectBase,
  kind: "choice",
  mode: 0,
  defaultChoice: 0,
});

function eventEffect(effect: ScriptEffect): EventEffect {
  return {
    scriptName: "test",
    scriptLocation: "Test/test.json",
    instructionIndex: effect.instructionIndex,
    path: ALWAYS,
    afterBattle: false,
    effect,
  };
}

function node(input: {
  readonly mapId: number;
  readonly entityId: number;
  readonly name: string;
  readonly layer?: string | null;
  readonly writes: readonly EventFlagWrite[];
  readonly effects?: readonly EventEffect[];
  readonly availability?: PathCondition;
}): EventNode {
  return {
    id: `${input.mapId}:event:${input.entityId}:1,1:0`,
    mapId: input.mapId,
    mapName: `Map_${input.mapId}`,
    objectKind: "event",
    objectName: input.name,
    cell: [1, 1],
    entityId: input.entityId,
    scriptId: input.entityId,
    scriptName: nextScript(input.entityId),
    scriptLocation: "Test/test.json",
    layer: input.layer ?? `ev_e_${String(input.entityId).padStart(4, "0")}`,
    availability: input.availability ?? ALWAYS,
    effects: input.effects ?? [],
    writes: input.writes,
    reads: [],
  };
}

function nextScript(seed: number): string {
  return `sc_e_${String(seed).padStart(4, "0")}`;
}

export const syntheticMessages: ReadonlyMap<string, string> = new Map([
  ["TEST_LEAVE", "要离开测试镇吗？"],
]);

export const syntheticNodes: readonly EventNode[] = [
  {
    ...node({
      mapId: 10,
      entityId: 9,
      name: "测试离开",
      layer: "entity_default",
      writes: [],
      effects: [eventEffect(messageEffect("TEST_LEAVE")), eventEffect(choiceEffect())],
    }),
    objectKind: "exit",
  },
  node({ mapId: 13, entityId: 1, name: "进入洞窟", writes: [flag(5)], effects: [] }),
  node({
    mapId: 13,
    entityId: 2,
    name: "洞窟的敌人",
    writes: [flag(6)],
    effects: [eventEffect(battleEffect(900, true))],
  }),
  node({
    mapId: 14,
    entityId: 3,
    name: "打开水晶",
    writes: [flag(12)],
    effects: [eventEffect(flagEffect(12))],
  }),
  node({ mapId: 15, entityId: 4, name: "下一章剧情", writes: [flag(20)], effects: [] }),
];

/** The chapter-1 story window: flags 1..19, ending at the next chapter's first flag 20. */
export const syntheticRange = { chapter: 1, from: 1, to: 3 };
