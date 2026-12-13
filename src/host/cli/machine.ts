/**
 * Operate the Windows game host from the dev box or on the host itself: check PowerShell, see
 * which game is open, launch one, or fetch the assemblies reverse engineering needs. It replaces
 * the old Python CLI's `ping`, `launch` and `fetch-assemblies` commands; `link` and `deploy` are
 * one-time setup and are not here (machine/sync.sh syncs the scripts).
 *
 *   node src/host/cli/machine.ts ping
 *   node src/host/cli/machine.ts running
 *   node src/host/cli/machine.ts launch ff5 [--timeout 300]
 *   node src/host/cli/machine.ts fetch-assemblies ff5
 *
 * The machine settings come from machine/machine.env. `--machine-env <path>` (or
 * FFPR_MACHINE_ENV) points at another file; tests use it so they never touch the real one.
 */

import { mkdir, rm } from "node:fs/promises";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { byKey, depsDir, describeError } from "../../shared/index.ts";
import { runningGames } from "../../io/live/running.ts";
import {
  CalledProcessError,
  deployedScript,
  launchMessage,
  launchStatus,
  loadMachine,
  runPs,
  runScp,
  target,
  type Machine,
} from "../../io/live/machine.ts";

const USAGE = `用法: node src/host/cli/machine.ts <子命令> [参数]

子命令:
  ping                   检查连接,打印游戏主机上的 PowerShell 版本和当前账号;本机模式也打印根目录
  running                看游戏主机上开着哪一作
  launch <ffN>           在游戏主机桌面上启动一作,打印中文结果
  fetch-assemblies <ffN> 取回逆向需要的程序集到 <deps>/<ffN>/

参数:
  --timeout <秒>         launch 等多久,默认 300 秒
  --machine-env <文件>   游戏主机配置,默认 machine/machine.env
  -h, --help             显示这段说明

作品名是 ff1 … ff6。`;

interface Options {
  readonly machineEnv?: string;
  readonly timeout: number;
}

async function ping(machine: Machine): Promise<number> {
  if (machine.mode === "local") {
    process.stdout.write(`本机模式\n根目录:${machine.root}\n`);
  }
  const result = await runPs(
    machine,
    "$id = [Security.Principal.WindowsIdentity]::GetCurrent()\n" +
      "$admin = ([Security.Principal.WindowsPrincipal]$id).IsInRole('Administrators')\n" +
      "'PowerShell ' + $PSVersionTable.PSVersion.ToString()\n" +
      "'用户 ' + $id.Name + $(if ($admin) { '(管理员)' } else { '(普通用户)' })",
    { capture: true },
  );
  process.stdout.write(result.stdout);
  return 0;
}

async function running(machine: Machine): Promise<number> {
  const keys = await runningGames(machine);
  if (keys.length === 0) {
    console.log("没有游戏在运行");
    return 0;
  }
  console.log(`开着的作品:${keys.map((key) => byKey(key).label).join("、")}`);
  return 0;
}

async function launch(
  machine: Machine,
  gameKey: string | undefined,
  timeout: number,
): Promise<number> {
  const game = byKey(requireGame(gameKey, "launch"));
  const status = await launchStatus(machine, game, timeout);
  console.log(`已请求启动 ${game.label}:${launchMessage(status)}`);
  return status.state === "error" ? 1 : 0;
}

async function fetchAssemblies(machine: Machine, gameKey: string | undefined): Promise<number> {
  const game = byKey(requireGame(gameKey, "fetch-assemblies"));
  const result = await runPs(
    machine,
    `& ${deployedScript(machine, "collect-assemblies.ps1")} -Game ${game.key}`,
    { check: false },
  );
  if (result.returnCode !== 0) {
    console.error("游戏主机上的收集脚本没有成功,见上面的提示");
    return result.returnCode;
  }
  const deps = depsDir();
  const destination = join(deps, game.key);
  await rm(destination, { recursive: true, force: true });
  await mkdir(deps, { recursive: true });
  const source = `${machine.root}/staging/${game.key}`;
  if (machine.mode === "local") {
    await runScp(machine, source, destination);
  } else {
    await runScp(machine, `${target(machine)}:${source}`, deps);
  }
  console.log(`已取回到 ${destination}`);
  return 0;
}

function requireGame(gameKey: string | undefined, command: string): string {
  if (!gameKey) throw new Error(`${command} 需要作品名,例如 ff5`);
  return gameKey;
}

async function run(argv: string[]): Promise<number> {
  let parsed;
  try {
    parsed = parseArgs({
      args: argv,
      allowPositionals: true,
      options: {
        help: { type: "boolean", short: "h" },
        "machine-env": { type: "string" },
        timeout: { type: "string" },
      },
    });
  } catch (error) {
    console.error(`错误:${describeError(error)}\n`);
    console.error(USAGE);
    return 2;
  }
  const { values, positionals } = parsed;
  if (values.help === true || positionals.length === 0) {
    console.log(USAGE);
    return 0;
  }
  const command = positionals[0] ?? "";
  const options: Options = {
    machineEnv: values["machine-env"] ?? process.env.FFPR_MACHINE_ENV,
    timeout: parseTimeout(values.timeout),
  };
  const machine = await loadMachine(options.machineEnv);
  switch (command) {
    case "ping":
      return await ping(machine);
    case "running":
      return await running(machine);
    case "launch":
      return await launch(machine, positionals[1], options.timeout);
    case "fetch-assemblies":
      return await fetchAssemblies(machine, positionals[1]);
    default:
      console.error(`错误:未知的子命令 ${command}\n`);
      console.error(USAGE);
      return 2;
  }
}

function parseTimeout(value: string | undefined): number {
  if (value === undefined) return 300;
  const seconds = Number(value);
  if (!Number.isFinite(seconds) || seconds <= 0) {
    throw new Error(`--timeout 需要一个正数秒数,收到 ${value}`);
  }
  return seconds;
}

try {
  process.exitCode = await run(process.argv.slice(2));
} catch (error) {
  if (error instanceof CalledProcessError) {
    console.error(`错误:${error.message}`);
    process.exitCode = error.returnCode || 1;
  } else {
    console.error(`错误:${describeError(error)}`);
    process.exitCode = 1;
  }
}
