/**
 * The machine command line, driven end to end with a fake ssh/scp on PATH and a fake bridge
 * machine configuration in a temporary directory. Nothing here reads machine/machine.env or
 * connects to a real machine.
 */

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { MACHINE_ENV } from "../../src/shared/paths.ts";

const CLI = join(import.meta.dirname, "..", "..", "src", "host", "cli", "machine.ts");
const FAKE_SSH = join(import.meta.dirname, "..", "fixtures", "io", "fake-ssh.mjs");

interface Response {
  readonly stdout?: string;
  readonly stderr?: string;
  readonly code?: number;
  readonly delayMs?: number;
}

interface Harness {
  readonly directory: string;
  readonly env: NodeJS.ProcessEnv;
  readonly log: string;
  readonly machineEnv: string;
}

async function harness(responses: readonly Response[]): Promise<Harness> {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-machine-cli-"));
  const bin = join(directory, "bin");
  await mkdir(bin);
  const config = join(directory, "fake-ssh.json");
  const log = join(directory, "ssh.log");
  const track = join(directory, "ssh.track");
  const machineEnv = join(directory, "machine.env");
  await writeFile(config, JSON.stringify({ responses }), "utf8");
  await writeFile(log, "", "utf8");
  await writeFile(track, "", "utf8");
  await writeFile(
    machineEnv,
    "GAME_HOST=192.0.2.10\n" +
      "GAME_HOST_USER=ffpr\n" +
      `GAME_HOST_KEY=${join(directory, "id_ed25519")}\n` +
      "GAME_HOST_ROOT=C:/ffpr\n" +
      "GAME_HOST_DESKTOP_USER=DOMAIN\\user\n",
    "utf8",
  );
  const wrapper =
    "#!/bin/sh\n" +
    `FAKE_SSH_CONFIG=${shellQuote(config)} FAKE_SSH_LOG=${shellQuote(log)} ` +
    `FAKE_SSH_TRACK=${shellQuote(track)} ` +
    `exec ${shellQuote(process.execPath)} ${shellQuote(FAKE_SSH)} "$@"\n`;
  for (const name of ["ssh", "scp"]) {
    const path = join(bin, name);
    await writeFile(path, wrapper, "utf8");
    await chmod(path, 0o755);
  }
  await chmod(config, 0o600);
  return {
    directory,
    log,
    machineEnv,
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH ?? ""}`,
      FFPR_DEPS: join(directory, "deps"),
      FFPR_MACHINE_ENV: machineEnv,
    },
  };
}

async function run(
  harness: Harness,
  ...args: string[]
): Promise<{ code: number; stdout: string; stderr: string }> {
  const child = spawn(process.execPath, [CLI, ...args], {
    env: harness.env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk: Buffer) => {
    stdout += chunk.toString("utf8");
  });
  child.stderr.on("data", (chunk: Buffer) => {
    stderr += chunk.toString("utf8");
  });
  const code = await new Promise<number>((resolve, reject) => {
    child.on("error", reject);
    child.on("close", (value) => {
      resolve(value ?? -1);
    });
  });
  return { code, stdout, stderr };
}

async function calls(path: string): Promise<{ args: string[]; stdin: string }[]> {
  const body = await readFile(path, "utf8");
  return body
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as { args: string[]; stdin: string });
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

void test("ping checks SSH and prints what the machine's PowerShell says", async () => {
  const fixture = await harness([{ stdout: "PowerShell 5.1\n用户 FFPR\\ffpr(普通用户)\n" }]);
  try {
    const result = await run(fixture, "ping");
    assert.equal(result.code, 0);
    assert.equal(result.stdout, "PowerShell 5.1\n用户 FFPR\\ffpr(普通用户)\n");
    const logged = await calls(fixture.log);
    assert.equal(logged.length, 1);
    assert.ok(logged[0]?.args.includes("-EncodedCommand"));
  } finally {
    await rm(fixture.directory, { recursive: true, force: true });
  }
});

void test("running prints which title is open with one SSH call", async () => {
  const fixture = await harness([{ stdout: '["ff5","ff9"]\n' }]);
  try {
    const result = await run(fixture, "running");
    assert.equal(result.code, 0);
    assert.equal(result.stdout, "开着的作品:FF5\n");
    assert.equal((await calls(fixture.log)).length, 1);
  } finally {
    await rm(fixture.directory, { recursive: true, force: true });
  }
});

void test("launch prints the launch_message sentence", async () => {
  const status = {
    state: "started",
    window_small: true,
    window_width: 700,
    window_height: 400,
    requested_again: true,
  };
  const fixture = await harness([{ stdout: "" }, { stdout: JSON.stringify(status) }]);
  try {
    const result = await run(fixture, "launch", "ff5", "--machine-env", fixture.machineEnv);
    assert.equal(result.code, 0);
    assert.equal(
      result.stdout,
      "已请求启动 FF5:已启动，窗口 700×400 太小（宽 < 800），补发过一次启动请求\n",
    );
    assert.equal((await calls(fixture.log)).length, 2);
  } finally {
    await rm(fixture.directory, { recursive: true, force: true });
  }
});

void test("launch reports a refused start with the machine's note", async () => {
  const status = {
    state: "refused",
    note: "FF3 还开着，一次只开一作，先关掉它",
  };
  const fixture = await harness([{ stdout: "" }, { stdout: JSON.stringify(status) }]);
  try {
    const result = await run(fixture, "launch", "ff5", "--machine-env", fixture.machineEnv);
    assert.equal(result.code, 0);
    assert.equal(result.stdout, "已请求启动 FF5:FF3 还开着，一次只开一作，先关掉它\n");
  } finally {
    await rm(fixture.directory, { recursive: true, force: true });
  }
});

void test("fetch-assemblies collects on the machine and copies the directory into deps", async () => {
  const fixture = await harness([{ stdout: "C:/ffpr/staging/ff5\n" }, { stdout: "" }]);
  try {
    const result = await run(
      fixture,
      "fetch-assemblies",
      "ff5",
      "--machine-env",
      fixture.machineEnv,
    );
    assert.equal(result.code, 0);
    assert.equal(
      result.stdout,
      `C:/ffpr/staging/ff5\n已取回到 ${join(fixture.env.FFPR_DEPS ?? "", "ff5")}\n`,
    );
    const logged = await calls(fixture.log);
    assert.equal(logged.length, 2);
    assert.ok(logged[0]?.args.includes("-EncodedCommand"));
    assert.ok(logged[1]?.args.includes("-r"));
    assert.ok(logged[1]?.args.some((arg) => arg.includes("/staging/ff5")));
  } finally {
    await rm(fixture.directory, { recursive: true, force: true });
  }
});

void test("io tests never read the real machine/machine.env", async () => {
  // Every machine test either loads a temporary file or sets FFPR_MACHINE_ENV; none calls the
  // production loader without a path, and none imports the constant that points at the repo.
  const files = (await readdir(import.meta.dirname)).filter((name) => name.endsWith(".test.ts"));
  for (const name of files) {
    const source = await readFile(join(import.meta.dirname, name), "utf8");
    assert.doesNotMatch(source, /loadMachine\(\s*\)/u, `${name} loads the default machine.env`);
    if (name !== "machine-cli.test.ts") {
      assert.doesNotMatch(source, /\bMACHINE_ENV\b/u, `${name} uses the real MACHINE_ENV`);
    }
  }
  assert.ok(MACHINE_ENV.endsWith(join("machine", "machine.env")));
});
