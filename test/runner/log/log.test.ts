/**
 * Task 22: the structured log keeps the old `run-<game>.jsonl` shape, now below `runDir()`, and
 * a failed append still costs one warning rather than the run.
 */

import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { readRunEvents, RunLogger, runFile } from "../../../src/runner/index.ts";

void test("runFile 放在 shared/paths 的 runDir 下", () => {
  assert.equal(
    runFile("ff5", { FFPR_DEPS: "/tmp/ffpr-test-deps" }),
    "/tmp/ffpr-test-deps/run/run-ff5.jsonl",
  );
});

void test("the run log fills at, run, chapter, segment, section and station on every line", async (context) => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-run-writer-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  const file = join(directory, "run-ff5.jsonl");
  const runLog = new RunLogger({
    game: "ff5",
    file,
    run: "r1",
    chapter: 2,
    segment: 1,
    section: "第二节",
  });
  runLog.record({ type: "station.start", station: 0, do: "move", to: "10:2,2", attempt: 1 });
  runLog.record({ type: "warn", reason: "测试" });
  await runLog.flush();
  const lines = (await readFile(file, "utf8")).trim().split("\n");
  assert.equal(lines.length, 2);
  for (const line of lines) {
    const parsed: unknown = JSON.parse(line);
    assert.equal(typeof parsed, "object");
    const event = parsed as Record<string, unknown>;
    assert.equal(typeof event.at, "string");
    assert.equal(event.run, "r1");
    assert.equal(event.chapter, 2);
    assert.equal(event.segment, 1);
    assert.equal(event.section, "第二节");
    assert.ok("station" in event);
  }
  const events = await readRunEvents(file);
  assert.equal(events.length, 2);
  assert.equal(events[0]?.station, 0);
  assert.equal(events[1]?.station, null);
});

void test("a failed write costs one warning, not one per event", async (context) => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-run-warn-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  // A directory cannot be appended to; the writer must keep running and warn once.
  const file = join(directory, "not-a-file");
  await mkdir(file);
  const warnings: string[] = [];
  const runLog = new RunLogger({
    game: "ff5",
    file,
    run: "r1",
    warn: (message) => warnings.push(message),
  });
  runLog.record({ type: "warn", reason: "一" });
  runLog.record({ type: "warn", reason: "二" });
  await runLog.flush();
  assert.equal(warnings.length, 1);
  assert.match(warnings[0] ?? "", /写不了执行日志/u);
});

void test("a missing log reads as empty and a broken line is skipped", async (context) => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-run-read-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  assert.deepEqual(await readRunEvents(join(directory, "missing.jsonl")), []);
  const file = join(directory, "run-ff5.jsonl");
  await writeFile(
    file,
    [
      JSON.stringify({ at: "2026-01-01T00:00:00.000Z", run: "r1", type: "run.start" }),
      "{ broken",
      JSON.stringify({ at: "2026-01-01T00:00:00.000Z", run: "r1", type: "not-an-event" }),
      JSON.stringify({
        at: "2026-01-01T00:00:01.000Z",
        run: "r1",
        chapter: 2,
        segment: 0,
        section: "第一节",
        station: null,
        type: "run.end",
      }),
      "",
    ].join("\n"),
    "utf8",
  );
  const events = await readRunEvents(file);
  assert.equal(events.length, 2);
  assert.equal(events[0]?.type, "run.start");
  assert.equal(events[1]?.type, "run.end");
});
