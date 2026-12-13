import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { byKey } from "../../src/shared/games.ts";
import {
  CalledProcessError,
  ConfigError,
  PS_PRELUDE,
  decodeClixml,
  deployedScript,
  encodePs,
  launch,
  loadMachine,
  localSessionCommand,
  psCommand,
  psQuote,
  reasonOf,
  runInSession,
  runPs,
  runScp,
  scp,
  secureRootScript,
  sessionRequest,
  ssh,
  type Machine,
} from "../../src/io/live/machine.ts";

interface MachineFixture {
  readonly ps_quote: readonly {
    readonly text: string;
    readonly expected: string;
  }[];
  readonly encode_ps: readonly {
    readonly script: string;
    readonly expected: string;
  }[];
  readonly prelude: string;
  readonly decode_clixml: readonly {
    readonly input: string;
    readonly expected: string;
  }[];
  readonly session_request: readonly {
    readonly file: string;
    readonly args: readonly string[];
    readonly cwd: string | null;
    readonly wait: boolean;
    readonly keys: readonly string[];
    readonly id_length: number;
  }[];
  readonly secure_root_script: string;
  readonly deployed_script: string;
  readonly target: string;
  readonly ssh: readonly string[];
  readonly scp: readonly string[];
}

const fixture = JSON.parse(
  await readFile(join(import.meta.dirname, "..", "fixtures", "io", "game-host.json"), "utf8"),
) as MachineFixture;

const MACHINE: Machine = {
  host: "192.168.1.20",
  user: "ffpr",
  key: "/home/dev/.ssh/game_host_ed25519",
  root: "C:/ffpr",
  desktopUser: "DOMAIN\\user",
  bridgeUrl: "http://192.168.1.20:47800",
  devboxAddress: "192.168.1.10",
};

const FAKE_SSH = join(import.meta.dirname, "..", "fixtures", "io", "fake-ssh.mjs");
const SHELL_ENV_HELPER = join(import.meta.dirname, "..", "..", "machine", "env.sh");

void test("psQuote doubles single quotes and encodePs is UTF-16LE base64", () => {
  for (const item of fixture.ps_quote) assert.equal(psQuote(item.text), item.expected);
  for (const item of fixture.encode_ps) assert.equal(encodePs(item.script), item.expected);
  assert.equal(PS_PRELUDE, fixture.prelude);
});

void test("decodeClixml recovers errors and warnings", () => {
  for (const item of fixture.decode_clixml) {
    assert.equal(decodeClixml(item.input), item.expected);
  }
});

void test("sessionRequest has the expected shape and a 12-hex id", () => {
  for (const item of fixture.session_request) {
    const request = sessionRequest(item.file, item.args, item.cwd, item.wait);
    assert.deepEqual(Object.keys(request).sort(), item.keys);
    assert.equal(request.id.length, item.id_length);
    assert.match(request.id, /^[0-9a-f]{12}$/);
  }
});

void test("secure_root_script matches the reference and needs the desktop user", () => {
  assert.equal(secureRootScript(MACHINE), fixture.secure_root_script);
  assert.throws(
    () => secureRootScript({ ...MACHINE, desktopUser: undefined }),
    (error: unknown) => {
      assert.ok(error instanceof ConfigError);
      assert.match(error.message, /GAME_HOST_DESKTOP_USER/);
      return true;
    },
  );
});

void test("deployedScript, ssh and scp use the dedicated key and reuse a connection", () => {
  assert.equal(deployedScript(MACHINE, "FfprCommon.psm1"), fixture.deployed_script);
  assert.equal(`${MACHINE.user}@${MACHINE.host}`, fixture.target);
  assert.deepEqual(ssh(MACHINE), withHome(fixture.ssh));
  assert.deepEqual(scp(MACHINE), withHome(fixture.scp));
});

void test("loadMachine reports a missing file and missing machine.env fields", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-"));
  const fakeHome = join(directory, "home");
  await mkdir(fakeHome, { recursive: true });
  try {
    const path = join(directory, "machine.env");
    await assert.rejects(loadMachine(path), (error: unknown) => {
      assert.ok(error instanceof ConfigError);
      assert.match(error.message, /machine\.env\.example/);
      return true;
    });
    await writeFile(path, "GAME_HOST=10.0.0.2\n", "utf8");
    await assert.rejects(loadMachine(path), /GAME_HOST_USER/);
    await writeFile(path, "GAME_HOST=10.0.0.2\nGAME_HOST_USER=me\n", "utf8");
    const { value: machine, stderr } = await withHomeEnv(fakeHome, () =>
      captureStderr(() => loadMachine(path)),
    );
    assert.equal(`${machine.user}@${machine.host}`, "me@10.0.0.2");
    assert.equal(machine.root, "C:/ffpr");
    assert.equal(machine.sessionTask, "FFPR-Agent-Session");
    assert.equal(machine.sshCommand, "ssh");
    assert.equal(machine.key, join(fakeHome, ".ssh", "game_host_ed25519"));
    assert.equal(stderr, "");
    assert.ok(ssh(machine).includes("BatchMode=yes"));
    assert.ok(ssh(machine).includes("IdentitiesOnly=yes"));
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine selects local mode from the environment without a machine.env or SSH settings", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-local-"));
  try {
    const missing = join(directory, "missing.env");
    const machine = await loadMachine(missing, undefined, {
      platform: "win32",
      env: { FFPR_GAME_HOST: "local", GAME_HOST_ROOT: "D:/games" },
    });
    assert.equal(machine.mode, "local");
    assert.equal(machine.host, "local");
    assert.equal(machine.root, "D:/games");
    assert.equal(machine.user, undefined);
    assert.equal(machine.key, undefined);
    assert.throws(() => ssh(machine), /本机模式不支持 SSH/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine accepts GAME_HOST=local in machine.env and environment values win", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-local-"));
  try {
    const path = join(directory, "machine.env");
    await writeFile(path, "GAME_HOST=local\nGAME_HOST_ROOT=C:/from-file\n", "utf8");
    const fromFile = await loadMachine(path, undefined, { platform: "win32", env: {} });
    assert.equal(fromFile.mode, "local");
    assert.equal(fromFile.root, "C:/from-file");
    const fromEnvironment = await loadMachine(path, undefined, {
      platform: "win32",
      env: { FFPR_GAME_HOST: "local", GAME_HOST_ROOT: "C:/from-environment" },
    });
    assert.equal(fromEnvironment.mode, "local");
    assert.equal(fromEnvironment.root, "C:/from-environment");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine rejects local mode on non-Windows platforms", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-local-"));
  try {
    await assert.rejects(
      loadMachine(join(directory, "missing.env"), undefined, {
        platform: "linux",
        env: { FFPR_GAME_HOST: "local" },
      }),
      /本机模式只能在 Windows 游戏主机上运行.*linux/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("psCommand starts local PowerShell directly with the same encoded prelude", () => {
  const machine = {
    mode: "local",
    host: "local",
    root: "C:/ffpr",
  } as const;
  const script = "Write-Output '本机'";
  assert.deepEqual(psCommand(machine, script), [
    "powershell.exe",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-EncodedCommand",
    encodePs(script),
  ]);
  assert.ok(!psCommand(machine, script).includes("ssh"));
});

void test("runInSession writes a unique local request and starts the script without schtasks", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-local-session-"));
  try {
    const log = await useFakeSsh(directory, [
      { stdout: "1\n" },
      { stdout: "" },
      { stdout: '{"state":"done","ok":true}' },
      { stdout: '{"state":"done","ok":true}' },
    ]);
    const machine = {
      mode: "local",
      host: "local",
      root: "C:/ffpr",
      powerShellCommand: FAKE_SSH,
    } as const;
    const request = sessionRequest("powershell.exe", ["-NoProfile"], null, true);
    const status = await runInSession(machine, request, 5);
    assert.equal(status.state, "done");
    await waitForSshCalls(log, 4);
    const calls = await readSshLog(log);
    const scripts = calls.map((call) => {
      const index = call.args.indexOf("-EncodedCommand");
      if (index < 0) return "";
      return Buffer.from(call.args[index + 1] ?? "", "base64").toString("utf16le");
    });
    assert.ok(scripts[0]?.includes("(Get-Process -Id $PID).SessionId"));
    const requestPath = `C:/ffpr/session/${request.id}.request.json`;
    assert.ok(scripts[1]?.includes(requestPath));
    assert.ok(scripts[1]?.includes(JSON.stringify(request).replaceAll("'", "''")));
    assert.ok(scripts.every((script) => !script.includes("schtasks")));
    const launcher = calls.find((call) => call.args.includes("-File"));
    assert.ok(launcher);
    assert.deepEqual(launcher.args, localSessionCommand(machine, requestPath).slice(1));
    assert.ok(launcher.args.includes("Hidden"));
    assert.ok(!launcher.args.includes("schtasks"));
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("runScp copies files directly in local mode", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-local-copy-"));
  try {
    const source = join(directory, "source");
    const destination = join(directory, "destination");
    await writeFile(source, "自编截图占位\n", "utf8");
    const result = await runScp(
      { mode: "local", host: "local", root: "C:/ffpr" },
      source,
      destination,
    );
    assert.equal(result.returnCode, 0);
    assert.equal(await readFile(destination, "utf8"), "自编截图占位\n");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("runInSession rejects session zero before writing a local request", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-local-session-"));
  try {
    const log = await useFakeSsh(directory, [{ stdout: "0\n" }]);
    const machine = {
      mode: "local",
      host: "local",
      root: "C:/ffpr",
      powerShellCommand: FAKE_SSH,
    } as const;
    await assert.rejects(
      runInSession(machine, sessionRequest("powershell.exe", [], null, false), 5),
      /SessionId=0.*run\.sh --session/,
    );
    assert.equal((await readSshLog(log)).length, 1);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

async function waitForSshCalls(path: string, count: number): Promise<void> {
  const deadline = Date.now() + 5000;
  while ((await readSshLog(path)).length < count) {
    if (Date.now() > deadline) throw new Error("本机 PowerShell 假进程没有记录完整调用");
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

function withHome(values: readonly string[]): string[] {
  return values.map((value) => value.replace("<home>", homedir()));
}

void test("runPs sends an EncodedCommand over the configured ssh and returns stdout", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-ssh-"));
  try {
    const log = await useFakeSsh(directory, [{ stdout: "你好\n" }]);
    const machine = { ...MACHINE, sshCommand: FAKE_SSH };
    const script = "Write-Host '你好'";
    const result = await runPs(machine, script, { capture: true });
    assert.equal(result.stdout, "你好\n");
    const [call] = await readSshLog(log);
    assert.ok(call);
    assert.ok(call.args.includes("IdentitiesOnly=yes"));
    assert.ok(call.args.includes("BatchMode=yes"));
    const index = call.args.indexOf("-EncodedCommand");
    assert.ok(index >= 0);
    const encoded = call.args[index + 1];
    assert.ok(encoded);
    assert.equal(Buffer.from(encoded, "base64").toString("utf16le"), PS_PRELUDE + script);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("runPs raises CalledProcessError by default and can skip the check", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-ssh-"));
  try {
    await useFakeSsh(directory, [
      { stdout: "", stderr: "", code: 3 },
      { stdout: "", stderr: "", code: 3 },
    ]);
    const machine = { ...MACHINE, sshCommand: FAKE_SSH };
    await assert.rejects(runPs(machine, "throw"), (error: unknown) => {
      assert.ok(error instanceof CalledProcessError);
      assert.equal(error.returnCode, 3);
      return true;
    });
    const result = await runPs(machine, "throw", { check: false });
    assert.equal(result.returnCode, 3);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("runInSession returns the status the scheduled task wrote", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-ssh-"));
  try {
    const log = await useFakeSsh(directory, [
      { stdout: "" },
      { stdout: '{"state":"done","ok":true}' },
    ]);
    const machine = { ...MACHINE, sshCommand: FAKE_SSH };
    const request = sessionRequest("powershell.exe", ["-NoProfile"], null, false);
    const status = await runInSession(machine, request, 5);
    assert.equal(status.state, "done");
    assert.equal((await readSshLog(log)).length, 2);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

async function useFakeSsh(
  directory: string,
  responses: readonly { stdout?: string; stderr?: string; code?: number }[],
): Promise<string> {
  const config = join(directory, "fake-ssh.json");
  const log = join(directory, "ssh.log");
  await writeFile(config, JSON.stringify({ responses }), "utf8");
  await writeFile(log, "", "utf8");
  await chmod(config, 0o600);
  process.env.FAKE_SSH_CONFIG = config;
  process.env.FAKE_SSH_LOG = log;
  return log;
}

async function readSshLog(path: string): Promise<{ args: string[]; stdin: string }[]> {
  const text = await readFile(path, "utf8");
  return text
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as { args: string[]; stdin: string });
}

void test("a failed command reports PowerShell's reason, not its encoded command line", () => {
  // Real stderr from wait-title.ps1 (10-27), after decodeClixml.
  const stderr = [
    "120 秒内没有看到桥插件 0.7.3 到达标题画面",
    "所在位置 C:\\ffpr\\deploy\\laptop\\wait-title.ps1:43 字符: 20",
    '+ ... f (-not $found) { throw "$TimeoutSeconds 秒内没有看到桥插件 $Version 到达标题画面" }',
    "+                       ~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
    "    + CategoryInfo          : OperationStopped: (120 秒内…:String) [], RuntimeException",
    "    + FullyQualifiedErrorId : 120 秒内没有看到桥插件 0.7.3 到达标题画面",
    "",
  ].join("\r\n");
  assert.equal(reasonOf(stderr), "120 秒内没有看到桥插件 0.7.3 到达标题画面");
  const error = new CalledProcessError(1, ["ssh", "-EncodedCommand", "WwBD"], "", stderr);
  assert.equal(error.message, "命令退出码 1:120 秒内没有看到桥插件 0.7.3 到达标题画面");
  assert.ok(!error.message.includes("EncodedCommand"));
  assert.equal(new CalledProcessError(255, ["ssh", "x"], "", "").message, "命令退出码 255:ssh");
});

void test("launch throws the note when the machine refuses because another game is open", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-ssh-"));
  try {
    await useFakeSsh(directory, [
      { stdout: "" },
      {
        stdout: JSON.stringify({
          state: "refused",
          note: "FF3 还开着，一次只开一作，先关掉它",
        }),
      },
    ]);
    const machine = { ...MACHINE, sshCommand: FAKE_SSH };
    await assert.rejects(launch(machine, byKey("ff5"), 5), /FF3 还开着，一次只开一作，先关掉它/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine accepts deprecated LAPTOP_* names with stderr notices", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-"));
  try {
    const path = join(directory, "machine.env");
    const legacyKey = join(directory, "legacy_ed25519");
    await writeFile(
      path,
      [
        "LAPTOP_HOST=192.0.2.11",
        "LAPTOP_USER=legacy-user",
        "LAPTOP_DESKTOP_USER=LEGACY\\desktop",
        `LAPTOP_KEY=${legacyKey}`,
        "LAPTOP_ROOT=C:/legacy-ffpr",
        "LAPTOP_SESSION_TASK=Legacy-Session-Task",
      ].join("\n") + "\n",
      "utf8",
    );
    const { value: machine, stderr } = await captureStderr(() => loadMachine(path));
    assert.equal(machine.host, "192.0.2.11");
    assert.equal(machine.user, "legacy-user");
    assert.equal(machine.desktopUser, "LEGACY\\desktop");
    assert.equal(machine.key, legacyKey);
    assert.equal(machine.root, "C:/legacy-ffpr");
    assert.equal(machine.sessionTask, "Legacy-Session-Task");
    assert.match(stderr, /`LAPTOP_HOST` is deprecated, rename it to `GAME_HOST`/);
    assert.match(stderr, /`LAPTOP_USER` is deprecated, rename it to `GAME_HOST_USER`/);
    assert.match(
      stderr,
      /`LAPTOP_DESKTOP_USER` is deprecated, rename it to `GAME_HOST_DESKTOP_USER`/,
    );
    assert.match(stderr, /`LAPTOP_KEY` is deprecated, rename it to `GAME_HOST_KEY`/);
    assert.match(stderr, /`LAPTOP_ROOT` is deprecated, rename it to `GAME_HOST_ROOT`/);
    assert.match(
      stderr,
      /`LAPTOP_SESSION_TASK` is deprecated, rename it to `GAME_HOST_SESSION_TASK`/,
    );

    const log = await useFakeSsh(directory, [
      { stdout: "" },
      { stdout: '{"state":"done","ok":true}' },
    ]);
    await runInSession(
      { ...machine, sshCommand: FAKE_SSH },
      sessionRequest("powershell.exe", [], null, false),
      5,
    );
    const [firstCall] = await readSshLog(log);
    assert.ok(firstCall);
    const encodedIndex = firstCall.args.indexOf("-EncodedCommand");
    const encoded = encodedIndex >= 0 ? firstCall.args[encodedIndex + 1] : undefined;
    assert.ok(encoded);
    assert.match(
      Buffer.from(encoded, "base64").toString("utf16le"),
      /schtasks\.exe \/run \/tn 'Legacy-Session-Task'/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine prefers GAME_HOST* over LAPTOP_* when both are set", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-"));
  try {
    const path = join(directory, "machine.env");
    const newKey = join(directory, "new_ed25519");
    const oldKey = join(directory, "old_ed25519");
    await writeFile(
      path,
      [
        "GAME_HOST=192.0.2.20",
        "LAPTOP_HOST=192.0.2.99",
        "LAPTOP_USER=old-user",
        "GAME_HOST_USER=new-user",
        "GAME_HOST_DESKTOP_USER=NEW\\desktop",
        "LAPTOP_DESKTOP_USER=OLD\\desktop",
        `LAPTOP_KEY=${oldKey}`,
        `GAME_HOST_KEY=${newKey}`,
        "GAME_HOST_ROOT=C:/new-ffpr",
        "LAPTOP_ROOT=C:/old-ffpr",
        "LAPTOP_SESSION_TASK=Old-Task",
        "GAME_HOST_SESSION_TASK=New-Task",
      ].join("\n") + "\n",
      "utf8",
    );
    const { value: machine, stderr } = await captureStderr(() => loadMachine(path));
    assert.equal(machine.host, "192.0.2.20");
    assert.equal(machine.user, "new-user");
    assert.equal(machine.desktopUser, "NEW\\desktop");
    assert.equal(machine.key, newKey);
    assert.equal(machine.root, "C:/new-ffpr");
    assert.equal(machine.sessionTask, "New-Task");
    assert.equal(stderr, "");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("loadMachine falls back to ~/.ssh/ffpr_laptop_ed25519 only when game_host_ed25519 is absent", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-game-host-"));
  const fakeHome = join(directory, "home");
  const sshDir = join(fakeHome, ".ssh");
  await mkdir(sshDir, { recursive: true });
  try {
    const path = join(directory, "machine.env");
    await writeFile(path, "GAME_HOST=192.0.2.10\nGAME_HOST_USER=ffpr\n", "utf8");
    const legacyKey = join(sshDir, "ffpr_laptop_ed25519");
    const preferredKey = join(sshDir, "game_host_ed25519");
    await writeFile(legacyKey, "legacy-key\n", "utf8");

    const fallback = await withHomeEnv(fakeHome, () => captureStderr(() => loadMachine(path)));
    assert.equal(fallback.value.key, legacyKey);
    assert.match(
      fallback.stderr,
      /`~\/\.ssh\/ffpr_laptop_ed25519` is deprecated, set `GAME_HOST_KEY` or rename it to `~\/\.ssh\/game_host_ed25519`/,
    );

    await writeFile(preferredKey, "new-key\n", "utf8");
    const preferred = await withHomeEnv(fakeHome, () => captureStderr(() => loadMachine(path)));
    assert.equal(preferred.value.key, preferredKey);
    assert.equal(preferred.stderr, "");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("machine/env.sh handles legacy names, new-name precedence, and SSH key fallback", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-env-sh-"));
  const fakeHome = join(directory, "home");
  const sshDir = join(fakeHome, ".ssh");
  await mkdir(sshDir, { recursive: true });
  try {
    const legacyEnv = join(directory, "legacy.env");
    const legacyKey = join(directory, "legacy_key");
    await writeFile(
      legacyEnv,
      [
        "LAPTOP_HOST=192.0.2.11",
        "LAPTOP_USER=legacy-user",
        "LAPTOP_DESKTOP_USER=LEGACY\\desktop",
        `LAPTOP_KEY=${legacyKey}`,
        "LAPTOP_ROOT=C:/legacy-ffpr",
        "LAPTOP_SESSION_TASK=Legacy-Task",
      ].join("\n") + "\n",
      "utf8",
    );
    const legacy = await runShellEnv(legacyEnv, fakeHome);
    assert.equal(legacy.code, 0);
    assert.equal(
      legacy.stdout.trim(),
      `192.0.2.11|legacy-user|LEGACY\\desktop|${legacyKey}|C:/legacy-ffpr|Legacy-Task`,
    );
    assert.match(legacy.stderr, /`LAPTOP_HOST` is deprecated, rename it to `GAME_HOST`/);
    assert.match(legacy.stderr, /`LAPTOP_USER` is deprecated, rename it to `GAME_HOST_USER`/);
    assert.match(
      legacy.stderr,
      /`LAPTOP_DESKTOP_USER` is deprecated, rename it to `GAME_HOST_DESKTOP_USER`/,
    );
    assert.match(legacy.stderr, /`LAPTOP_KEY` is deprecated, rename it to `GAME_HOST_KEY`/);
    assert.match(legacy.stderr, /`LAPTOP_ROOT` is deprecated, rename it to `GAME_HOST_ROOT`/);
    assert.match(
      legacy.stderr,
      /`LAPTOP_SESSION_TASK` is deprecated, rename it to `GAME_HOST_SESSION_TASK`/,
    );

    const bothEnv = join(directory, "both.env");
    const newKey = join(directory, "new_key");
    await writeFile(
      bothEnv,
      [
        "GAME_HOST=192.0.2.20",
        "LAPTOP_HOST=192.0.2.99",
        "LAPTOP_USER=old-user",
        "GAME_HOST_USER=new-user",
        "GAME_HOST_DESKTOP_USER=NEW\\desktop",
        "LAPTOP_DESKTOP_USER=OLD\\desktop",
        `LAPTOP_KEY=${legacyKey}`,
        `GAME_HOST_KEY=${newKey}`,
        "GAME_HOST_ROOT=C:/new-ffpr",
        "LAPTOP_ROOT=C:/old-ffpr",
        "LAPTOP_SESSION_TASK=Old-Task",
        "GAME_HOST_SESSION_TASK=New-Task",
      ].join("\n") + "\n",
      "utf8",
    );
    const both = await runShellEnv(bothEnv, fakeHome);
    assert.equal(both.code, 0);
    assert.equal(
      both.stdout.trim(),
      `192.0.2.20|new-user|NEW\\desktop|${newKey}|C:/new-ffpr|New-Task`,
    );
    assert.equal(both.stderr, "");

    const noKeyEnv = join(directory, "nokey.env");
    await writeFile(noKeyEnv, "GAME_HOST=192.0.2.30\nGAME_HOST_USER=ffpr\n", "utf8");
    const fallbackKeyFile = join(sshDir, "ffpr_laptop_ed25519");
    const newKeyFile = join(sshDir, "game_host_ed25519");
    await writeFile(fallbackKeyFile, "legacy\n", "utf8");
    const keyFallback = await runShellEnv(noKeyEnv, fakeHome);
    assert.equal(keyFallback.code, 0);
    assert.equal(
      keyFallback.stdout.trim(),
      `192.0.2.30|ffpr||${fallbackKeyFile}|C:/ffpr|FFPR-Agent-Session`,
    );
    assert.match(keyFallback.stderr, /`~\/\.ssh\/ffpr_laptop_ed25519` is deprecated/);

    await writeFile(newKeyFile, "new\n", "utf8");
    const keyPreferred = await runShellEnv(noKeyEnv, fakeHome);
    assert.equal(keyPreferred.code, 0);
    assert.equal(
      keyPreferred.stdout.trim(),
      `192.0.2.30|ffpr||${newKeyFile}|C:/ffpr|FFPR-Agent-Session`,
    );
    assert.equal(keyPreferred.stderr, "");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

async function withHomeEnv<T>(home: string, run: () => Promise<T>): Promise<T> {
  const previous = process.env.HOME;
  process.env.HOME = home;
  try {
    return await run();
  } finally {
    if (previous === undefined) delete process.env.HOME;
    else process.env.HOME = previous;
  }
}

async function captureStderr<T>(run: () => Promise<T>): Promise<{ value: T; stderr: string }> {
  const chunks: string[] = [];
  const original = process.stderr.write.bind(process.stderr);
  process.stderr.write = (chunk: string | Uint8Array): boolean => {
    chunks.push(typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8"));
    return true;
  };
  try {
    const value = await run();
    return { value, stderr: chunks.join("") };
  } finally {
    process.stderr.write = original;
  }
}

async function runShellEnv(
  envFile: string,
  home: string,
): Promise<{ code: number; stdout: string; stderr: string }> {
  const script =
    'set -euo pipefail; source "$1"; load_game_host_env; ' +
    'printf "%s|%s|%s|%s|%s|%s\\n" ' +
    '"$GAME_HOST" "$GAME_HOST_USER" "$GAME_HOST_DESKTOP_USER" ' +
    '"$GAME_HOST_KEY" "$GAME_HOST_ROOT" "$GAME_HOST_SESSION_TASK"';
  const child = spawn("bash", ["-c", script, "_", SHELL_ENV_HELPER], {
    env: { ...process.env, HOME: home, FFPR_MACHINE_ENV: envFile },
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
