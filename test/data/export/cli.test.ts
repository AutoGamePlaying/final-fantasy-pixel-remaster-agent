import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import {
  access,
  cp,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import { parseGameItems, parseGameMapFile, parseWorldEncounters } from "../../../src/data/index.ts";
import { REPO } from "../../../src/shared/index.ts";
import { FIXTURE_FILES } from "./helpers.ts";

const execute = promisify(execFile);
const CLI = join(REPO, "src", "host", "cli", "export-game-files.ts");
const TRANSPORTATION_CSV = "id,type_id\n1,1\n2,2\n3,11\n4,8\n";

interface FixtureObject {
  name?: string;
  properties?: { name: string; value: unknown }[];
}

interface FixtureEntity {
  layers?: { objects?: FixtureObject[] }[];
}

async function addShipOnlyExit(exportRoot: string): Promise<void> {
  const master = join(exportRoot, "ff1", "export", "Data", "Master");
  await writeFile(join(master, "transportation.csv"), TRANSPORTATION_CSV);
  const path = join(
    exportRoot,
    "ff1",
    "export",
    "Res",
    "Map",
    "Map_70001",
    "Map_70001",
    "entity_default.json",
  );
  const entity = JSON.parse(await readFile(path, "utf8")) as FixtureEntity;
  const gate = entity.layers
    ?.flatMap((layer) => layer.objects ?? [])
    .find((object) => object.name === "测试门");
  if (gate === undefined) throw new Error("自编 fixture 缺少测试门");
  gate.properties = [...(gate.properties ?? []), { name: "target_transportation_ids", value: "2" }];
  await writeFile(path, `${JSON.stringify(entity, null, 2)}\n`);
}

interface FakeWorkspace {
  readonly root: string;
  readonly deps: string;
  readonly exportRoot: string;
}

async function makeFakeWorkspace(): Promise<FakeWorkspace> {
  const root = await mkdtemp(join(tmpdir(), "ffpr-export-cli-"));
  const deps = join(root, "deps");
  const exportRoot = join(root, "game-export");
  await mkdir(deps, { recursive: true });
  await mkdir(join(exportRoot, "ff1"), { recursive: true });
  await cp(FIXTURE_FILES, join(exportRoot, "ff1", "export"), { recursive: true });
  await addShipOnlyExit(exportRoot);
  return { root, deps, exportRoot };
}

function runCli(
  args: readonly string[],
  workspace: FakeWorkspace,
  envOverrides: NodeJS.ProcessEnv = {},
) {
  return execute(process.execPath, [CLI, ...args], {
    cwd: REPO,
    env: {
      ...process.env,
      FFPR_DEPS: workspace.deps,
      FFPR_GAME_EXPORT: workspace.exportRoot,
      ...envOverrides,
    },
  });
}

void test("the CLI exports fabricated maps and items to knowledge/<game>/files by default", async () => {
  const workspace = await makeFakeWorkspace();
  const { deps, exportRoot } = workspace;
  try {
    const { stdout } = await runCli(["ff1"], workspace);
    assert.match(
      stdout,
      new RegExp(
        `^来源：.*ff1[/\\\\]export（Steam 构建号 test-build-1，ffpr-export 0\\.0\\.0-test）`,
        "u",
      ),
    );
    assert.ok(stdout.includes(join(exportRoot, "ff1", "export")), stdout);
    assert.match(stdout, /地图 2\/2 张/u);
    const output = join(deps, "knowledge", "ff1", "files");
    const map = parseGameMapFile(
      JSON.parse(await readFile(join(output, "maps", "7.json"), "utf8")) as unknown,
    );
    assert.ok(map);
    assert.deepEqual(Object.keys(map), [
      "id",
      "name",
      "title",
      "packageName",
      "assetName",
      "titleKey",
      "areaId",
      "saveAvailable",
      "requiredStepsMin",
      "requiredStepsMax",
      "subtractSteps",
      "width",
      "height",
      "chests",
      "exits",
      "events",
      "jumps",
      "npcs",
      "hiddenItems",
      "hiddenItemSkipped",
      "savePoints",
      "restorePoints",
      "moveAreas",
      "collision",
      "damage",
      "hiddenPassages",
      "toLayers",
      "unresolved",
      "worldExits",
      "points",
    ]);
    assert.deepEqual(map.title, { ja: "テスト庭園", en: "Test Garden", zhc: "测试庭院" });
    assert.equal(map.events.length, 4);
    assert.equal(map.exits.length, 3);
    const world = parseGameMapFile(
      JSON.parse(await readFile(join(output, "maps", "1.json"), "utf8")) as unknown,
    );
    assert.ok(world);
    assert.deepEqual(world.world?.modes.walk, ["101", "110"]);
    assert.ok(world.exits.some((entry) => entry.toMap === 22 && entry.toPoint === 9));
    const items = parseGameItems(
      JSON.parse(await readFile(join(output, "items.json"), "utf8")) as unknown,
    );
    assert.equal(items.length, 3);
    assert.equal(items[0]?.names.en, "Test Sword");
    const potion = items.find((item) => item.id === 102);
    assert.ok(potion);
    assert.deepEqual(potion.restores, { hp: 12 });
    assert.deepEqual(potion.cures, ["测试毒"]);
    assert.equal(potion.revive, null);
    const summary = JSON.parse(await readFile(join(output, "summary.json"), "utf8")) as {
      maps: number;
      submapsOnDisk: number;
      unmappedSubmaps: string[];
    };
    assert.equal(summary.maps, 2);
    assert.equal(summary.submapsOnDisk, 3);
    assert.deepEqual(summary.unmappedSubmaps, ["Map_Unlisted"]);
    const worldExport = parseWorldEncounters(
      JSON.parse(await readFile(join(output, "world-encounters.json"), "utf8")) as unknown,
      "ff1",
    );
    assert.deepEqual([...worldExport.maps.keys()], [1]);
    assert.equal(worldExport.grids.get(4)?.cells.length, 6);
    const area = worldExport.areas.get(400);
    assert.ok(area);
    assert.equal(area.id, 1);
    assert.deepEqual(
      area.feet.filter((foot) => foot.monsterSetId > 0).map((foot) => foot.foot),
      [5, 17],
    );
    const foot5 = area.feet.find((foot) => foot.foot === 5);
    assert.ok(foot5);
    assert.deepEqual(foot5.groups, [{ partyId: 800, weight: 5, monsterIds: [71, 72, 71] }]);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI reads transportation.csv and keeps a one-vehicle allow-list", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    await runCli(["ff1"], workspace);
    const map = parseGameMapFile(
      JSON.parse(
        await readFile(join(workspace.deps, "knowledge", "ff1", "files", "maps", "7.json"), "utf8"),
      ) as unknown,
    );
    const gate = map?.exits.find((exit) => exit.name === "测试门");
    assert.ok(gate);
    assert.deepEqual(gate.allowedTransport, ["ship"]);
    assert.equal(gate.requiresVehicle, "ship");
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI reports a missing transportation.csv", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    await rm(join(workspace.exportRoot, "ff1", "export", "Data", "Master", "transportation.csv"));
    await assert.rejects(runCli(["ff1"], workspace), /读不了必需的主数据表.*transportation\.csv/u);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI accepts --out at knowledge/<game>/files", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    const output = join(workspace.deps, "knowledge", "ff1", "files");
    await runCli(["ff1", "--out", output], workspace);
    await access(join(output, "summary.json"));
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI refuses a game directory that symlinks outside the fake deps", async () => {
  const workspace = await makeFakeWorkspace();
  const outside = await mkdtemp(join(tmpdir(), "ffpr-export-outside-"));
  try {
    await writeFile(join(outside, "keep.txt"), "keep\n");
    await mkdir(join(workspace.deps, "knowledge"), { recursive: true });
    await symlink(outside, join(workspace.deps, "knowledge", "ff1"));
    await assert.rejects(runCli(["ff1"], workspace), /本仓库之外|软链接/u);
    assert.deepEqual(await readdir(outside), ["keep.txt"]);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  }
});

void test("the CLI refuses another location below knowledge", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    const output = join(workspace.deps, "knowledge", "ff2", "files");
    await assert.rejects(
      runCli(["ff1", "--out", output], workspace),
      /knowledge 下只允许|导出目录/u,
    );
    await assert.rejects(access(output));
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI refuses an output outside the fake deps", async () => {
  const workspace = await makeFakeWorkspace();
  const outside = await mkdtemp(join(tmpdir(), "ffpr-export-outside-"));
  try {
    await assert.rejects(
      runCli(["ff1", "--out", join(outside, "files")], workspace),
      /本仓库之外|软链接/u,
    );
    assert.deepEqual(await readdir(outside), []);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  }
});

void test("a failed export keeps the old export and leaves no staging directory", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    await writeFile(
      join(
        workspace.exportRoot,
        "ff1",
        "export",
        "Res",
        "Map",
        "Map_10090",
        "Map_10090",
        "entity_default.json",
      ),
      "{ broken",
    );
    const output = join(workspace.deps, "knowledge", "ff1", "files");
    await mkdir(output, { recursive: true });
    await writeFile(join(output, "summary.json"), '{"old":true}\n');
    await assert.rejects(runCli(["ff1"], workspace), /读不懂地图实体/u);
    assert.equal(await readFile(join(output, "summary.json"), "utf8"), '{"old":true}\n');
    assert.deepEqual(await readdir(output), ["summary.json"]);
    assert.deepEqual(await readdir(join(workspace.deps, "knowledge", "ff1")), ["files"]);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI reports a clear error without ENOENT stack when game export is missing", async () => {
  const workspace = await makeFakeWorkspace();
  const missingRoot = join(workspace.root, "missing-export");
  try {
    await assert.rejects(
      runCli(["ff1"], workspace, { FFPR_GAME_EXPORT: missingRoot }),
      (error: unknown) => {
        const stderr =
          typeof error === "object" &&
          error !== null &&
          "stderr" in error &&
          typeof error.stderr === "string"
            ? error.stderr
            : "";
        assert.match(stderr, /不存在/u);
        assert.match(stderr, /ffpr-export build-db --keep-json/u);
        assert.match(stderr, /FFPR_GAME_EXPORT/u);
        assert.doesNotMatch(stderr, /ENOENT/u);
        assert.doesNotMatch(stderr, /\n\s+at /u);
        return true;
      },
    );
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});

void test("the CLI still requires a game name", async () => {
  const workspace = await makeFakeWorkspace();
  try {
    await assert.rejects(runCli([], workspace), /用法/u);
  } finally {
    await rm(workspace.root, { recursive: true, force: true });
  }
});
