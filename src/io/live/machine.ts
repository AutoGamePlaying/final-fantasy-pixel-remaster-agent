/**
 * The link to the Windows game host: PowerShell over -EncodedCommand, programs started on the
 * desktop, and launching a game. Remote mode uses SSH and the logon-only scheduled task; local
 * mode runs on the game host itself and starts the session script directly.
 *
 * Every process is spawned asynchronously: the plugin lives in dsh's event loop, so a blocking
 * SSH call would freeze the whole harness. All waiting functions take the caller's signal and
 * kill the child when it aborts.
 *
 * Names on the game host are deliberately unchanged (the FFPR-Agent-Session task, C:/ffpr/...
 * and deploy/laptop): the game host already has them.
 */

import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cp, stat } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import {
  MACHINE_ENV,
  describeError,
  isMissingFile,
  num,
  readEnvFile,
  text,
  truthy,
  type Game,
  type Json,
} from "../../shared/index.ts";

export const SESSION_TASK = "FFPR-Agent-Session";

const LEGACY_MACHINE_ENV_KEYS = {
  GAME_HOST: "LAPTOP_HOST",
  GAME_HOST_USER: "LAPTOP_USER",
  GAME_HOST_DESKTOP_USER: "LAPTOP_DESKTOP_USER",
  GAME_HOST_KEY: "LAPTOP_KEY",
  GAME_HOST_ROOT: "LAPTOP_ROOT",
  GAME_HOST_SESSION_TASK: "LAPTOP_SESSION_TASK",
} as const;

export type GameHostEnvKey = keyof typeof LEGACY_MACHINE_ENV_KEYS;

const DEFAULT_SSH_KEY_NAME = "game_host_ed25519";
const LEGACY_SSH_KEY_NAME = "ffpr_laptop_ed25519";

/**
 * Without this, PowerShell writes to the SSH pipe in the OEM code page and Chinese is garbled.
 */
export const PS_PRELUDE =
  "[Console]::OutputEncoding = [Text.Encoding]::UTF8; $OutputEncoding = [Text.Encoding]::UTF8; " +
  "$ProgressPreference = 'SilentlyContinue'; $ErrorActionPreference = 'Stop'\n";

/** With stderr on a pipe, powershell.exe serialises its error and warning streams as CLIXML. */
const CLIXML_BLOCK = /(<Objs\b.*?<\/Objs>)/s;
const CLIXML_STRING = /<S S="(\w+)">(.*?)<\/S>/gs;
const CLIXML_ESCAPE = /_x([0-9A-Fa-f]{4})_/g;

export class ConfigError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ConfigError";
  }
}

export class CalledProcessError extends Error {
  readonly returnCode: number;
  readonly cmd: readonly string[];
  readonly stdout: string;
  readonly stderr: string;

  /**
   * The message carries the reason (the program's own error text, for PowerShell the decoded
   * CLIXML), not the command line: the model reads it in `工具出错`, and the command with its
   * base64 script told it nothing (10-27: "命令退出码 1:ssh … -EncodedCommand WwBD…" while
   * the pilot agent was not running). `cmd` keeps the command line for callers that need it.
   */
  constructor(returnCode: number, cmd: readonly string[], stdout: string, stderr: string) {
    super(`命令退出码 ${returnCode}:${reasonOf(stderr) || cmd[0] || "?"}`);
    this.name = "CalledProcessError";
    this.returnCode = returnCode;
    this.cmd = cmd;
    this.stdout = stdout;
    this.stderr = stderr;
  }
}

/** PowerShell's location and category lines around an error message. */
const ERROR_NOISE = /^(所在位置|At line|At char|\+ |\s+\+ |CategoryInfo|FullyQualifiedErrorId)/;
const REASON_CHARS = 300;

/** The meaningful lines of a failed program's stderr, e.g. "试玩助手没有运行:先运行 ffpr-pilot start". */
export function reasonOf(stderr: string): string {
  const lines = stderr
    .split(/\r\n|\r|\n/)
    .map((line) => line.trimEnd())
    .filter((line) => line.trim() !== "" && !ERROR_NOISE.test(line));
  return lines.join(" / ").slice(0, REASON_CHARS);
}

export class TimeoutError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "TimeoutError";
  }
}

interface MachineBase {
  readonly root: string;
  /** The account logged on to the desktop, which the remote session task runs as. */
  readonly desktopUser?: string;
  /** Scheduled task name in remote mode; defaults to SESSION_TASK. */
  readonly sessionTask?: string;
  /**
   * The LAN link to the bridge (control plan §5): its URL, and the address the game host sees the
   * dev box connect from (the dev box runs in a container, so it is the host's address).
   */
  readonly bridgeUrl?: string;
  readonly devboxAddress?: string;
  /** Tests point this at a fake PowerShell; production uses powershell.exe. */
  readonly powerShellCommand?: string;
}

export interface RemoteMachine extends MachineBase {
  /** Omitted in older callers, which are all remote. */
  readonly mode?: "remote";
  readonly host: string;
  readonly user: string;
  /** Path to the dedicated private key, kept as a string. */
  readonly key: string;
  /** Tests point this at a fake ssh script; production uses the one on PATH. */
  readonly sshCommand?: string;
}

export interface LocalMachine extends MachineBase {
  readonly mode: "local";
  readonly host: "local";
  readonly user?: undefined;
  readonly key?: undefined;
  /** Ignored locally; kept optional so existing remote-machine spreads stay type safe. */
  readonly sshCommand?: string;
}

export type Machine = RemoteMachine | LocalMachine;

export interface LoadMachineOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly platform?: NodeJS.Platform;
}

export interface ProcessResult {
  readonly stdout: string;
  readonly stderr: string;
  readonly returnCode: number;
}

interface RunOptions {
  capture?: boolean;
  check?: boolean;
  signal?: AbortSignal;
  env?: NodeJS.ProcessEnv;
  windowsHide?: boolean;
}

export interface PsOptions {
  check?: boolean;
  capture?: boolean;
  signal?: AbortSignal;
}

export interface SessionRequest {
  readonly id: string;
  readonly file: string;
  readonly args: readonly string[];
  readonly cwd: string | null;
  readonly wait: boolean;
}

/**
 * Read one game-host variable from a parsed machine.env, falling back to its deprecated legacy
 * name with a stderr notice. When both are set, the new name takes precedence.
 */
export function machineEnvValue(
  values: Readonly<Record<string, string>>,
  name: GameHostEnvKey,
  warn: (message: string) => void = writeDeprecationNotice,
): string | undefined {
  const value = values[name]?.trim();
  if (value) return value;
  const legacyName = LEGACY_MACHINE_ENV_KEYS[name];
  const legacyValue = values[legacyName]?.trim();
  if (legacyValue) {
    warn(`\`${legacyName}\` is deprecated, rename it to \`${name}\``);
    return legacyValue;
  }
  return undefined;
}

/**
 * Resolve the default SSH private key under <home>/.ssh: prefer game_host_ed25519, falling back
 * to the deprecated legacy filename with a stderr notice when only the legacy file exists.
 */
export async function resolveDefaultKey(
  home: string = homedir(),
  signal?: AbortSignal,
  warn: (message: string) => void = writeDeprecationNotice,
): Promise<string> {
  const preferred = join(home, ".ssh", DEFAULT_SSH_KEY_NAME);
  const legacy = join(home, ".ssh", LEGACY_SSH_KEY_NAME);
  if (!(await isRegularFile(preferred, signal)) && (await isRegularFile(legacy, signal))) {
    warn(
      `\`~/.ssh/${LEGACY_SSH_KEY_NAME}\` is deprecated, set \`GAME_HOST_KEY\` or rename it to \`~/.ssh/${DEFAULT_SSH_KEY_NAME}\``,
    );
    return legacy;
  }
  return preferred;
}

/**
 * Read machine.env. Tests always pass an explicit path (or FFPR_MACHINE_ENV) so they never
 * touch the real machine/machine.env; production uses MACHINE_ENV.
 */
export async function loadMachine(
  path: string = process.env.FFPR_MACHINE_ENV || MACHINE_ENV,
  signal?: AbortSignal,
  options: LoadMachineOptions = {},
): Promise<Machine> {
  const env = options.env ?? process.env;
  const hostOverride = env.FFPR_GAME_HOST?.trim();
  let values: Record<string, string>;
  try {
    await stat(path);
    values = await readEnvFile(path, signal);
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error) && hostOverride === "local") {
      values = {};
    } else if (isMissingFile(error)) {
      throw new ConfigError(`缺少 ${path}:请复制 machine/machine.env.example 并填写`);
    } else {
      throw new ConfigError(`读不了 ${path}:${describeError(error)}`);
    }
  }
  const host = hostOverride || machineEnvValue(values, "GAME_HOST");
  if (host === "local") {
    const platform = options.platform ?? process.platform;
    if (platform !== "win32") {
      throw new ConfigError(`本机模式只能在 Windows 游戏主机上运行,当前平台是 ${platform}`);
    }
    const root =
      env.GAME_HOST_ROOT?.trim() || machineEnvValue(values, "GAME_HOST_ROOT") || "C:/ffpr";
    return { mode: "local", host: "local", root };
  }
  const user = machineEnvValue(values, "GAME_HOST_USER");
  const missing = [...(host ? [] : ["GAME_HOST"]), ...(user ? [] : ["GAME_HOST_USER"])];
  if (missing.length > 0) {
    throw new ConfigError(`${path} 里缺少 ${missing.join(", ")}`);
  }
  const configuredKey = machineEnvValue(values, "GAME_HOST_KEY");
  const key = configuredKey
    ? expandHome(configuredKey)
    : await resolveDefaultKey(homedir(), signal);
  const root = machineEnvValue(values, "GAME_HOST_ROOT") || "C:/ffpr";
  const desktopUser = machineEnvValue(values, "GAME_HOST_DESKTOP_USER");
  const sessionTask = machineEnvValue(values, "GAME_HOST_SESSION_TASK") || SESSION_TASK;
  // Missing means absent above; keep a check for the compiler.
  if (!host || !user) throw new ConfigError(`${path} 里缺少 GAME_HOST, GAME_HOST_USER`);
  return {
    mode: "remote",
    host,
    user,
    key,
    root,
    desktopUser,
    sessionTask,
    bridgeUrl: values.BRIDGE_URL || undefined,
    devboxAddress: values.DEVBOX_ADDRESS || undefined,
    sshCommand: "ssh",
  };
}

export function target(machine: Machine): string {
  const remote = requireRemote(machine, "SSH 目标地址");
  return `${remote.user}@${remote.host}`;
}

export function ssh(machine: Machine): string[] {
  const remote = requireRemote(machine, "SSH");
  return [remote.sshCommand || "ssh", ...options(remote), target(remote)];
}

export function scp(machine: Machine): string[] {
  const remote = requireRemote(machine, "SCP");
  return ["scp", ...options(remote), "-r"];
}

function requireRemote(machine: Machine, operation: string): RemoteMachine {
  if (machine.mode === "local") throw new ConfigError(`本机模式不支持 ${operation}`);
  return machine;
}

export function psQuote(value: string): string {
  return `'${value.replaceAll("'", "''")}'`;
}

/** Base64 of UTF-16LE, the format powershell -EncodedCommand expects. Avoids all quoting. */
export function encodePs(script: string): string {
  return Buffer.from(PS_PRELUDE + script, "utf16le").toString("base64");
}

/** Turn PowerShell's CLIXML stderr back into the text it would have printed. */
export function decodeClixml(value: string): string {
  if (!value.startsWith("#< CLIXML")) return value;
  const out: string[] = [];
  for (const part of value
    .slice("#< CLIXML".length)
    .replace(/^[\r\n]+/, "")
    .split(CLIXML_BLOCK)) {
    if (!part.startsWith("<Objs")) {
      out.push(part);
      continue;
    }
    for (const match of part.matchAll(CLIXML_STRING)) {
      const stream = match[1] ?? "";
      const raw = match[2] ?? "";
      const decoded = decodeHtmlEntities(raw).replace(CLIXML_ESCAPE, (_, hex: string) =>
        String.fromCodePoint(Number.parseInt(hex, 16)),
      );
      out.push((stream.toLowerCase() === "warning" ? "警告:" : "") + decoded);
    }
  }
  return out.join("").replaceAll("\r\n", "\n");
}

export function deployedScript(machine: Machine, name: string): string {
  return psQuote(`${machine.root}/deploy/laptop/${name}`);
}

export function sessionRequest(
  file: string,
  args: readonly string[],
  cwd: string | null,
  wait: boolean,
): SessionRequest {
  return {
    id: randomUUID().replaceAll("-", "").slice(0, 12),
    file,
    args,
    cwd,
    wait,
  };
}

export function psCommand(machine: Machine, script: string): string[] {
  const args = [
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-EncodedCommand",
    encodePs(script),
  ];
  if (machine.mode === "local") return [machine.powerShellCommand || "powershell.exe", ...args];
  return [...ssh(machine), "powershell", ...args];
}

/** Run PowerShell directly in local mode or over SSH in remote mode. */
export async function runPs(
  machine: Machine,
  script: string,
  options: PsOptions = {},
): Promise<ProcessResult> {
  // The machine's policy is AllSigned; Bypass for this process lets our unsigned scripts
  // run without changing the policy itself.
  const command = psCommand(machine, script);
  const result = await runProcess(command, {
    capture: options.capture === true,
    signal: options.signal,
    windowsHide: machine.mode === "local",
  });
  const stderr = decodeClixml(result.stderr);
  if (stderr) process.stderr.write(stderr);
  if (options.check !== false && result.returnCode !== 0) {
    throw new CalledProcessError(result.returnCode, command, result.stdout, stderr);
  }
  return { ...result, stderr };
}

/** Copy locally in local mode; run scp with the dedicated key in remote mode. */
export async function runScp(
  machine: Machine,
  sources: string | readonly string[],
  destination: string,
  options: Pick<RunOptions, "check" | "signal"> = {},
): Promise<ProcessResult> {
  const list = typeof sources === "string" ? [sources] : [...sources];
  if (machine.mode === "local") {
    return copyLocal(list, destination, options);
  }
  const command = [...scp(machine), ...list, destination];
  return runProcess(command, {
    capture: true,
    check: options.check !== false,
    signal: options.signal,
  });
}

async function copyLocal(
  sources: readonly string[],
  destination: string,
  options: Pick<RunOptions, "check" | "signal">,
): Promise<ProcessResult> {
  try {
    for (const source of sources) await cp(source, destination, { recursive: true });
    options.signal?.throwIfAborted();
    return { stdout: "", stderr: "", returnCode: 0 };
  } catch (error) {
    options.signal?.throwIfAborted();
    const stderr = `本地文件复制失败:${describeError(error)}`;
    if (options.check === false) return { stdout: "", stderr, returnCode: 1 };
    throw new CalledProcessError(1, ["本地文件复制", ...sources, destination], "", stderr);
  }
}

/** Run a program on the game host's desktop, without SSH or schtasks in local mode. */
export async function runInSession(
  machine: Machine,
  request: SessionRequest,
  timeout: number,
  signal?: AbortSignal,
): Promise<Json> {
  const local = machine.mode === "local";
  if (local) await requireDesktopSession(machine, signal);
  const session = `${machine.root}/session`;
  const body = JSON.stringify(request);
  const requestPath = `${session}/${local ? `${request.id}.request.json` : "request.json"}`;
  const writeRequest =
    `New-Item -ItemType Directory -Force ${psQuote(session)} | Out-Null\n` +
    `[IO.File]::WriteAllText(${psQuote(requestPath)}, ${psQuote(body)}, ` +
    "(New-Object Text.UTF8Encoding $false))\n";
  if (local) {
    await runPs(machine, writeRequest, { signal });
    signal?.throwIfAborted();
    await startHidden(localSessionCommand(machine, requestPath));
  } else {
    const taskName = machine.sessionTask || SESSION_TASK;
    await runPs(
      machine,
      writeRequest +
        // schtasks.exe, not Start-ScheduledTask: CIM is denied to ffpr's network logon.
        `schtasks.exe /run /tn ${psQuote(taskName)} | Out-Null\n` +
        "if ($LASTEXITCODE) { throw '触发计划任务失败:还没注册,或者没有授权给这个账号' }",
      { signal },
    );
  }
  const statusPath = psQuote(`${session}/${request.id}.status.json`);
  const deadline = performance.now() + timeout * 1000;
  // `refused` is the start script's answer when another game is still open (task 31); without it
  // here launch() would wait for the timeout instead of reading the note.
  const final = request.wait
    ? ["done", "error", "refused"]
    : ["started", "done", "error", "refused"];
  while (performance.now() < deadline) {
    const out = (
      await runPs(
        machine,
        `if (Test-Path ${statusPath}) { Get-Content ${statusPath} -Raw -Encoding UTF8 }`,
        { capture: true, signal },
      )
    ).stdout.trim();
    if (out) {
      const status = parseStatus(out);
      const state = status.state;
      if (typeof state === "string" && final.includes(state)) return status;
    }
    await sleep(2000, signal);
  }
  throw new TimeoutError(
    local
      ? "等待超时:本机会话脚本没有完成请求,请检查交互桌面会话"
      : "等待超时:游戏主机上可能没有登录桌面,或者还没注册计划任务",
  );
}

export function localSessionCommand(machine: LocalMachine, requestPath: string): string[] {
  return [
    machine.powerShellCommand || "powershell.exe",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-WindowStyle",
    "Hidden",
    "-File",
    `${machine.root}/deploy/laptop/run-in-session.ps1`,
    "-Request",
    requestPath,
  ];
}

const DESKTOP_SESSIONS = new WeakMap<LocalMachine, Promise<void>>();

async function requireDesktopSession(machine: LocalMachine, signal?: AbortSignal): Promise<void> {
  let checking = DESKTOP_SESSIONS.get(machine);
  if (checking === undefined) {
    checking = checkDesktopSession(machine, signal);
    DESKTOP_SESSIONS.set(machine, checking);
  }
  try {
    await checking;
  } catch (error) {
    if (DESKTOP_SESSIONS.get(machine) === checking) DESKTOP_SESSIONS.delete(machine);
    throw error;
  }
}

async function checkDesktopSession(machine: LocalMachine, signal?: AbortSignal): Promise<void> {
  const output = (
    await runPs(machine, "(Get-Process -Id $PID).SessionId", { capture: true, signal })
  ).stdout.trim();
  if (!/^\d+$/.test(output)) {
    throw new ConfigError("本机模式会话检查失败:PowerShell 没有返回有效的 SessionId");
  }
  if (Number(output) === 0) {
    throw new ConfigError(
      "本机模式必须运行在交互桌面会话里,当前 SessionId=0;请通过计划任务在桌面会话里运行,例如 AGP 的 run.sh --session",
    );
  }
}

function startHidden(command: readonly string[]): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const [executable, ...args] = command;
    if (!executable) {
      reject(new Error("命令是空的"));
      return;
    }
    const child = spawn(executable, args, {
      detached: true,
      stdio: "ignore",
      windowsHide: true,
    });
    child.once("error", (error) => {
      reject(new Error(`启动本机会话脚本失败:${describeError(error)}`, { cause: error }));
    });
    child.once("spawn", () => {
      child.unref();
      resolve();
    });
  });
}

/** Create the root and limit it to SYSTEM, Administrators, us and the desktop user. */
export function secureRootScript(machine: Machine): string {
  // The session task runs request.json as the desktop user, so nobody else may write here; the
  // default C:\ inheritance would let every local account (Codex sandboxes included) do so.
  if (!machine.desktopUser) {
    throw new ConfigError(
      "machine.env 里缺少 GAME_HOST_DESKTOP_USER(你登录桌面的账号,如 DOMAIN\\user)",
    );
  }
  return (
    `$root = ${psQuote(machine.root)}\n` +
    "New-Item -ItemType Directory -Force $root | Out-Null\n" +
    "$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value\n" +
    `$desktop = ([Security.Principal.NTAccount]${psQuote(machine.desktopUser)})` +
    ".Translate([Security.Principal.SecurityIdentifier]).Value\n" +
    "& icacls.exe $root /inheritance:r /grant:r " +
    "'*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' " +
    '"*${me}:(OI)(CI)F" "*${desktop}:(OI)(CI)M" | Out-Null\n' +
    'if ($LASTEXITCODE) { throw "icacls 失败,退出码 $LASTEXITCODE" }'
  );
}

/** The session task's status for a launch request; keeps every field launchMessage reads. */
export async function launchStatus(
  machine: Machine,
  game: Game,
  timeout = 300,
  signal?: AbortSignal,
): Promise<Json> {
  const request = sessionRequest(`steam://rungameid/${game.appId}`, [], null, false);
  return runInSession(machine, request, timeout, signal);
}

/**
 * One Chinese sentence for the result of Start-Game (FfprCommon.psm1). The CLI shows it after
 * "已请求启动 <作品>":
 */
export function launchMessage(status: Json): string {
  if (truthy(status.locked)) return "游戏主机锁屏了，等用户解锁";
  if (truthy(status.steam_dialog)) return "Steam 在等用户点对话框";
  const loginTimeout = num(status.steam_login_timeout);
  if (loginTimeout !== undefined && loginTimeout > 0) {
    return `${Math.trunc(loginTimeout)} 秒内没等到 Steam 登录`;
  }
  if (status.state === "refused") {
    return text(status.note)?.trim() || "别的作品还开着，一次只开一作";
  }
  if (truthy(status.already)) {
    return text(status.note)?.trim() || "已经开着";
  }
  if (status.state === "error") {
    return text(status.note)?.trim() || "启动失败";
  }
  const parts = ["已启动"];
  if (truthy(status.window_small)) {
    const width = num(status.window_width);
    const height = num(status.window_height);
    parts.push(
      width && height ? `窗口 ${width}×${height} 太小（宽 < 800）` : "窗口太小（宽 < 800）",
    );
  }
  const note = text(status.note);
  if (truthy(status.requested_again)) parts.push("补发过一次启动请求");
  else if (note?.includes("没等到游戏窗口")) parts.push(note);
  return parts.join("，");
}

/**
 * Ask Steam on the desktop to start the game; returns the session task's state.
 * 10-29 (task 23): run-in-session.ps1 now waits up to 120 seconds for the game window and only
 * then writes `started`, so the default wait has to allow that plus the round trips.
 */
export async function launch(
  machine: Machine,
  game: Game,
  timeout = 300,
  signal?: AbortSignal,
): Promise<string | undefined> {
  const status = await launchStatus(machine, game, timeout, signal);
  if (status.state === "refused") {
    const note = text(status.note)?.trim() ?? "";
    throw new Error(note || "游戏主机拒绝了启动游戏,但没有说明原因");
  }
  return typeof status.state === "string" ? status.state : undefined;
}

/** IdentitiesOnly: never fall back to keys in a forwarded ssh-agent, only the dedicated key.
 * WarnWeakCrypto=no: Windows OpenSSH 9.5 offers no post-quantum key exchange, and the warning
 * about it would otherwise precede every command. ControlMaster: reuse one connection for a few
 * minutes; the pilot sends many commands. */
function options(machine: RemoteMachine): string[] {
  return [
    "-i",
    machine.key,
    "-o",
    "IdentitiesOnly=yes",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "WarnWeakCrypto=no",
    "-o",
    "ControlMaster=auto",
    "-o",
    "ControlPersist=300",
    "-o",
    `ControlPath=${join(homedir(), ".ssh", "ffpr-cm-%C")}`,
  ];
}

function runProcess(command: readonly string[], options: RunOptions = {}): Promise<ProcessResult> {
  return new Promise<ProcessResult>((resolve, reject) => {
    const [executable, ...args] = command;
    if (!executable) {
      reject(new Error("命令是空的"));
      return;
    }
    const child = spawn(executable, args, {
      stdio: ["ignore", options.capture === true ? "pipe" : "inherit", "pipe"],
      env: options.env,
      signal: options.signal,
      windowsHide: options.windowsHide,
    });
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    child.stdout?.on("data", (chunk: Buffer) => stdout.push(chunk));
    child.stderr?.on("data", (chunk: Buffer) => stderr.push(chunk));
    child.on("error", (error) => {
      if (options.signal?.aborted) reject(abortReason(options.signal));
      else
        reject(
          new Error(`启动 ${executable} 失败:${describeError(error)}`, {
            cause: error,
          }),
        );
    });
    child.on("close", (code) => {
      const result: ProcessResult = {
        stdout: Buffer.concat(stdout).toString("utf8"),
        stderr: Buffer.concat(stderr).toString("utf8"),
        returnCode: code ?? -1,
      };
      if (options.check === true && result.returnCode !== 0) {
        reject(new CalledProcessError(result.returnCode, command, result.stdout, result.stderr));
        return;
      }
      resolve(result);
    });
  });
}

function parseStatus(value: string): Json {
  const parsed: unknown = JSON.parse(value);
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error("计划任务的 status.json 不是对象");
  }
  return parsed as Json;
}

function writeDeprecationNotice(message: string): void {
  process.stderr.write(`${message}\n`);
}

async function isRegularFile(path: string, signal?: AbortSignal): Promise<boolean> {
  try {
    const info = await stat(path);
    signal?.throwIfAborted();
    return info.isFile();
  } catch (error) {
    signal?.throwIfAborted();
    if (
      isMissingFile(error) ||
      (error instanceof Error && "code" in error && error.code === "ENOTDIR")
    ) {
      return false;
    }
    throw new ConfigError(`读不了 ${path}:${describeError(error)}`);
  }
}

function expandHome(path: string): string {
  if (path === "~") return homedir();
  if (path.startsWith("~/")) return join(homedir(), path.slice(2));
  return path;
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = (): void => {
      clearTimeout(timer);
      reject(abortReason(signal));
    };
    if (signal?.aborted) {
      clearTimeout(timer);
      reject(abortReason(signal));
      return;
    }
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

function abortReason(signal: AbortSignal | undefined): Error {
  const reason: unknown = signal?.reason;
  return reason instanceof Error ? reason : new DOMException("操作已取消", "AbortError");
}

/** The handful of HTML entities CLIXML uses. */
function decodeHtmlEntities(value: string): string {
  return value.replace(/&(#x[0-9A-Fa-f]+|#\d+|[a-zA-Z]+);/g, (match, body: string) => {
    if (body.startsWith("#x")) return String.fromCodePoint(Number.parseInt(body.slice(2), 16));
    if (body.startsWith("#")) return String.fromCodePoint(Number.parseInt(body.slice(1), 10));
    const named: Record<string, string> = {
      amp: "&",
      lt: "<",
      gt: ">",
      quot: '"',
      apos: "'",
      nbsp: "\u00a0",
    };
    return named[body] ?? match;
  });
}
