import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { access, mkdir, mkdtemp, readFile, realpath, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import test from "node:test";
import { hasVerifiedGameExport } from "../../../src/data/index.ts";
import {
  RUN_CHAPTER_STEP_TOOL_NAME,
  type ChapterStepValue,
  type JsonRpcResponse,
  type JsonRpcSuccessResponse,
  type SessionEndResult,
  type ToolsCallResult,
} from "../../../src/host/agp/index.ts";
import {
  chapterPlanPath,
  ChapterPlanStore,
  chapterProgressPath,
  readChapterProgress,
  type ChapterPlan,
} from "../../../src/runner/index.ts";
import { REPO } from "../../../src/shared/index.ts";

async function exists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

const DEPS = process.env.FFPR_DEPS;
const ENTRY = join(REPO, "src", "host", "cli", "agp-module.ts");
const CHAPTER_RUN_ENTRY = join(REPO, "src", "host", "cli", "chapter-run.ts");
const BASELINE_PLAN =
  DEPS === undefined ? null : join(DEPS, "run", "baseline", "ch1-live-plan.json");
const AVAILABLE =
  DEPS !== undefined &&
  (await hasVerifiedGameExport("ff5")) &&
  (await exists(join(DEPS, "knowledge", "ff5", "files", "summary.json")));
const SIM_EXEC_AVAILABLE =
  AVAILABLE &&
  BASELINE_PLAN !== null &&
  (await exists(BASELINE_PLAN)) &&
  (await exists(join(DEPS, "sim", "ff5-start.json")));

class LineQueue {
  private readonly ready: string[] = [];
  private readonly waiters: ((line: string) => void)[] = [];
  private readonly decoder = new StringDecoder("utf8");
  private buffer = "";
  private closed = false;

  push(chunk: Buffer): void {
    this.buffer += this.decoder.write(chunk);
    let index = this.buffer.indexOf("\n");
    while (index >= 0) {
      const line = this.buffer.slice(0, index).replace(/\r$/u, "");
      this.buffer = this.buffer.slice(index + 1);
      this.deliver(line);
      index = this.buffer.indexOf("\n");
    }
  }

  finish(): void {
    const rest = (this.buffer + this.decoder.end()).replace(/\r$/u, "");
    this.buffer = "";
    if (rest !== "") this.deliver(rest);
    this.closed = true;
  }

  nextLine(): Promise<string> {
    const queued = this.ready.shift();
    if (queued !== undefined) return Promise.resolve(queued);
    if (this.closed) return Promise.reject(new Error("子进程 stdout 已提前关闭"));
    return new Promise<string>((resolve) => {
      this.waiters.push(resolve);
    });
  }

  remaining(): readonly string[] {
    return this.ready;
  }

  private deliver(line: string): void {
    const waiter = this.waiters.shift();
    if (waiter !== undefined) waiter(line);
    else this.ready.push(line);
  }
}

void test(
  "真实数据子进程：agp-module.ts ff5 依次初始化、列工具、读第 1 章事实单并正常退出",
  { timeout: 120_000 },
  async (t) => {
    if (DEPS === undefined || !AVAILABLE) {
      t.skip("没有通过核对的 FF5 游戏导出，或缺少 FFPR_DEPS / 知识导出，跳过");
      return;
    }

    const child = spawn(process.execPath, [ENTRY, "ff5"], {
      cwd: REPO,
      env: { ...process.env, FFPR_DEPS: DEPS },
      stdio: ["pipe", "pipe", "pipe"],
    });

    const stdoutLines = new LineQueue();
    let stderrText = "";
    child.stdout.on("data", (chunk: Buffer) => {
      stdoutLines.push(chunk);
    });
    child.stdout.on("end", () => {
      stdoutLines.finish();
    });
    child.stderr.on("data", (chunk: Buffer) => {
      stderrText += chunk.toString("utf8");
    });

    const send = async (request: Record<string, unknown>): Promise<JsonRpcSuccessResponse> => {
      child.stdin.write(`${JSON.stringify(request)}\n`);
      const rawLine = await stdoutLines.nextLine();
      const parsed = JSON.parse(rawLine) as JsonRpcResponse;
      assert.equal(parsed.jsonrpc, "2.0");
      assert.equal(parsed.id, request.id);
      assert.ok("result" in parsed, `子进程返回错误：${rawLine}\nstderr:\n${stderrText}`);
      return parsed;
    };

    try {
      const initialized = await send({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocol_version: "1.0",
          client_name: "agp-real-test",
          client_version: "0.1.0",
        },
      });
      const info = (initialized.result as { info: Record<string, string> }).info;
      assert.equal(info.game_id, "ff5");
      assert.equal(info.toolset_version, "ffpr-planning-1");

      const listed = await send({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/list",
        params: {},
      });
      const tools = (listed.result as { tools: { name: string }[] }).tools;
      assert.deepEqual(
        tools.map((tool) => tool.name),
        ["read_chapter_facts", "read_guide", "submit_chapter_plan", "chapter_status"],
      );

      const called = await send({
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: {
          name: "read_chapter_facts",
          args: { chapter: 1 },
          run_id: "01935d00-0000-7000-8000-000000000101",
        },
      });
      const output = (
        called.result as {
          output: { is_error: boolean; content: { type: string; text: string }[] };
        }
      ).output;
      assert.equal(output.is_error, false, output.content[0]?.text ?? "");
      const factText = output.content[0]?.text ?? "";
      assert.ok(factText.trim().length > 0, "第 1 章事实单文本不应为空");
      assert.match(factText, /第 1 章事实单/u);

      child.stdin.end();
      const exitCode = await new Promise<number | null>((resolve, reject) => {
        child.once("error", reject);
        child.once("close", (code) => {
          resolve(code);
        });
      });
      assert.equal(exitCode, 0, `子进程非 0 退出，stderr:\n${stderrText}`);
      assert.deepEqual(stdoutLines.remaining(), []);
    } finally {
      if (child.exitCode === null) {
        child.kill();
      }
    }
  },
);

async function makeIsolatedDeps(sourceDeps: string, prefix: string): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), prefix));
  for (const name of ["ff5", "knowledge", "sim", "profiles"]) {
    const source = join(sourceDeps, name);
    if (await exists(source)) {
      await symlink(await realpath(source), join(dir, name));
    }
  }
  await mkdir(join(dir, "run"), { recursive: true });
  return dir;
}

function stationStatuses(
  progress: NonNullable<Awaited<ReturnType<typeof readChapterProgress>>>,
): readonly { readonly segment: number; readonly station: number; readonly status: string }[] {
  return progress.segments.flatMap((segment, segmentIndex) =>
    segment.stations.map((station) => ({
      segment: segmentIndex,
      station: station.index,
      status: station.status,
    })),
  );
}

void test(
  "真实数据：agp-module.ts --execute sim 跑第 1 章基准计划与 chapter-run.ts --sim 每站状态一致",
  { timeout: 180_000 },
  async (t) => {
    if (DEPS === undefined || BASELINE_PLAN === null || !SIM_EXEC_AVAILABLE) {
      t.skip("没有通过核对的 FF5 游戏导出，或缺少 FFPR_DEPS / ch1-live-plan.json，跳过");
      return;
    }

    const agpDeps = await makeIsolatedDeps(DEPS, "ffpr-agp-real-sim-");
    const cliDeps = await makeIsolatedDeps(DEPS, "ffpr-cli-real-sim-");
    try {
      const plan = JSON.parse(await readFile(BASELINE_PLAN, "utf8")) as ChapterPlan;
      const agpEnv: NodeJS.ProcessEnv = { ...process.env, FFPR_DEPS: agpDeps };
      const store = await ChapterPlanStore.load("ff5", chapterPlanPath("ff5", agpEnv));
      await store.save(plan);

      // 1) Run via AGP module subprocess over JSON-RPC stdio with `--execute sim`.
      const child = spawn(process.execPath, [ENTRY, "ff5", "--execute", "sim", "--deps", agpDeps], {
        cwd: REPO,
        env: agpEnv,
        stdio: ["pipe", "pipe", "pipe"],
      });
      const stdoutLines = new LineQueue();
      let stderrText = "";
      child.stdout.on("data", (chunk: Buffer) => {
        stdoutLines.push(chunk);
      });
      child.stdout.on("end", () => {
        stdoutLines.finish();
      });
      child.stderr.on("data", (chunk: Buffer) => {
        stderrText += chunk.toString("utf8");
      });

      const send = async (request: Record<string, unknown>): Promise<JsonRpcSuccessResponse> => {
        child.stdin.write(`${JSON.stringify(request)}\n`);
        const rawLine = await stdoutLines.nextLine();
        const parsed = JSON.parse(rawLine) as JsonRpcResponse;
        assert.equal(parsed.jsonrpc, "2.0");
        assert.equal(parsed.id, request.id);
        assert.ok("result" in parsed, `子进程返回错误：${rawLine}\nstderr:\n${stderrText}`);
        return parsed;
      };

      const steps: ChapterStepValue[] = [];
      let endReport: SessionEndResult["report"];
      try {
        await send({
          jsonrpc: "2.0",
          id: 1,
          method: "initialize",
          params: {
            protocol_version: "1.0",
            client_name: "agp-real-sim",
            client_version: "0.1.0",
          },
        });
        const listed = await send({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} });
        const tools = (listed.result as { tools: { name: string }[] }).tools;
        assert.ok(tools.some((tool) => tool.name === RUN_CHAPTER_STEP_TOOL_NAME));

        const runId = "01935d00-0000-7000-8000-000000000501";
        await send({
          jsonrpc: "2.0",
          id: 3,
          method: "session/start",
          params: { session: { run_id: runId, start_save: null } },
        });

        let nextId = 4;
        for (let guard = 0; guard < 200; guard += 1) {
          const called = await send({
            jsonrpc: "2.0",
            id: nextId,
            method: "tools/call",
            params: { name: RUN_CHAPTER_STEP_TOOL_NAME, args: {}, run_id: runId },
          });
          nextId += 1;
          const result = called.result as ToolsCallResult;
          assert.equal(result.output.is_error, false, JSON.stringify(result.output));
          const jsonBlock = result.output.content.find((block) => block.type === "json");
          assert.ok(jsonBlock !== undefined);
          const value = jsonBlock.value as ChapterStepValue;
          steps.push(value);
          if (value.state !== "running") break;
        }

        const ended = await send({
          jsonrpc: "2.0",
          id: nextId,
          method: "session/end",
          params: {},
        });
        endReport = (ended.result as SessionEndResult).report;

        child.stdin.end();
        const exitCode = await new Promise<number | null>((resolve, reject) => {
          child.once("error", reject);
          child.once("close", (code) => {
            resolve(code);
          });
        });
        assert.equal(exitCode, 0, `agp-module 非 0 退出，stderr:\n${stderrText}`);
      } finally {
        if (child.exitCode === null) child.kill();
      }

      // 2) Run the exact same plan via `chapter-run.ts --sim`.
      const cliChild = spawn(
        process.execPath,
        [CHAPTER_RUN_ENTRY, "ff5", "--sim", "--plan", BASELINE_PLAN, "--deps", cliDeps],
        {
          cwd: REPO,
          env: { ...process.env, FFPR_DEPS: cliDeps },
          stdio: ["ignore", "pipe", "pipe"],
        },
      );
      let cliStderr = "";
      cliChild.stderr.on("data", (chunk: Buffer) => {
        cliStderr += chunk.toString("utf8");
      });
      await new Promise<number | null>((resolve, reject) => {
        cliChild.once("error", reject);
        cliChild.once("close", (code) => {
          resolve(code);
        });
      });

      const agpProgress = await readChapterProgress("ff5", chapterProgressPath("ff5", agpEnv));
      const cliProgress = await readChapterProgress(
        "ff5",
        chapterProgressPath("ff5", { ...process.env, FFPR_DEPS: cliDeps }),
      );
      assert.ok(agpProgress !== null, `AGP 运行未写出章进度，stderr:\n${stderrText}`);
      assert.ok(cliProgress !== null, `chapter-run 未写出章进度，stderr:\n${cliStderr}`);

      assert.equal(agpProgress.status, cliProgress.status);
      assert.deepEqual(stationStatuses(agpProgress), stationStatuses(cliProgress));

      const finalStep = steps.at(-1);
      assert.ok(finalStep !== undefined);
      assert.equal(finalStep.state, cliProgress.status === "done" ? "done" : "blocked");
      assert.ok(endReport !== undefined);
      assert.equal(endReport.goal_met, cliProgress.status === "done");
      assert.equal(endReport.metrics.blocked, cliProgress.status === "blocked" ? 1 : 0);

      t.diagnostic(
        `AGP --execute sim 共 ${steps.length} 步，完成 ${String(endReport.metrics.stations_done)}/${String(endReport.metrics.stations_total)} 站，` +
          `最终状态 ${finalStep.state}（${finalStep.summary}）`,
      );
    } finally {
      await rm(agpDeps, { recursive: true, force: true });
      await rm(cliDeps, { recursive: true, force: true });
    }
  },
);
