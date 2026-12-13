import assert from "node:assert/strict";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";
import {
  MACHINE_ENV,
  REPO,
  configDir,
  depsDir,
  gameExportRoot,
  gameFilesDir,
  knowledgeDir,
  runDir,
  secretsPath,
} from "../../src/shared/paths.ts";

void test("the repo is two levels above src/shared", () => {
  assert.equal(REPO, resolve(import.meta.dirname, "..", ".."));
});

void test("depsDir defaults to <repo>/.deps and honors FFPR_DEPS", () => {
  assert.equal(depsDir({}), join(REPO, ".deps"));
  assert.equal(depsDir({ FFPR_DEPS: "/custom-deps" }), "/custom-deps");
});

void test("gameExportRoot follows FFPR_GAME_EXPORT, AGP_HOME, or ~/.agp", () => {
  assert.equal(gameExportRoot({ FFPR_GAME_EXPORT: "/custom-export" }), "/custom-export");
  assert.equal(
    gameExportRoot({ FFPR_GAME_EXPORT: "/custom-export", AGP_HOME: "/custom-agp" }),
    "/custom-export",
  );
  assert.equal(
    gameExportRoot({ AGP_HOME: "/custom-agp" }),
    join("/custom-agp", "final-fantasy-pixel-remaster-export", "export"),
  );
  assert.equal(
    gameExportRoot({}),
    join(homedir(), ".agp", "final-fantasy-pixel-remaster-export", "export"),
  );
});

void test("gameFilesDir puts one title's files under <gameExportRoot>/<game>/export", () => {
  assert.equal(
    gameFilesDir("ff5", { FFPR_GAME_EXPORT: "/custom-export", FFPR_DEPS: "/custom-deps" }),
    join("/custom-export", "ff5", "export"),
  );
  assert.equal(
    gameFilesDir("ff5", { AGP_HOME: "/custom-agp", FFPR_DEPS: "/custom-deps" }),
    join("/custom-agp", "final-fantasy-pixel-remaster-export", "export", "ff5", "export"),
  );
  assert.equal(
    gameFilesDir("ff5", { FFPR_DEPS: "/custom-deps" }),
    join(homedir(), ".agp", "final-fantasy-pixel-remaster-export", "export", "ff5", "export"),
  );
});

void test("knowledgeDir puts exported data under <deps>/knowledge/<game>", () => {
  assert.equal(knowledgeDir("ff5", {}), join(REPO, ".deps", "knowledge", "ff5"));
  assert.equal(knowledgeDir("ff5", { FFPR_DEPS: "/custom-deps" }), "/custom-deps/knowledge/ff5");
});

void test("runDir puts logs under <deps>/run", () => {
  assert.equal(runDir({}), join(REPO, ".deps", "run"));
  assert.equal(runDir({ FFPR_DEPS: "/custom-deps" }), "/custom-deps/run");
});

void test("MACHINE_ENV points at the uncommitted machine settings", () => {
  assert.equal(MACHINE_ENV, join(REPO, "machine", "machine.env"));
});

void test("configDir follows FFPR_CONFIG_DIR, XDG_CONFIG_HOME, or the home default", () => {
  assert.equal(configDir({ FFPR_CONFIG_DIR: "/config" }), "/config");
  assert.equal(configDir({ XDG_CONFIG_HOME: "/xdg" }), "/xdg/ffpr-agent");
  assert.equal(configDir({}), join(homedir(), ".config", "ffpr-agent"));
});

void test("secretsPath follows FFPR_SECRETS or the config dir", () => {
  assert.equal(secretsPath({ FFPR_SECRETS: "/secrets.env" }), "/secrets.env");
  assert.equal(secretsPath({ FFPR_CONFIG_DIR: "/config" }), "/config/secrets.env");
  assert.equal(secretsPath({}), join(configDir({}), "secrets.env"));
});
