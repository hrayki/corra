import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";
import type {
  PairRequest,
  PairResult,
  RunnerServiceState,
} from "../shared/types.ts";
import { defaultLocalSocketPath } from "./localSocket.ts";

const execFileAsync = promisify(execFile);

export type ServiceUnitSpec = {
  runnerBinary: string;
  hubUrl: string;
  tokenFile: string;
  socketPath: string;
  logFile?: string;
};

export function defaultTokenFile(): string {
  return path.join(os.homedir(), ".config", "corra", "token");
}

export function defaultLocalDbPath(
  env: NodeJS.ProcessEnv = process.env,
  home: string = os.homedir(),
): string {
  const xdg = env.XDG_DATA_HOME?.trim();
  return xdg
    ? path.join(xdg, "corra", "local.db")
    : path.join(home, ".local", "share", "corra", "local.db");
}

export function defaultRunnerBinary(): string {
  const envBin = process.env.CORRA_RUNNER_BIN?.trim();
  const candidates = [
    ...(envBin ? [envBin] : []),
    path.join(os.homedir(), ".local", "bin", "corra-runner"),
    "/usr/local/bin/corra-runner",
    "/usr/bin/corra-runner",
  ];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  return candidates[0];
}

export async function startLocalRunner(
  socketPath: string = defaultLocalSocketPath(),
  opts: {
    runnerBinary?: string;
    platform?: NodeJS.Platform;
    home?: string;
  } = {},
): Promise<void> {
  const platform = opts.platform ?? process.platform;
  const home = opts.home ?? os.homedir();
  const state = await queryRunnerService(false, socketPath, platform, home);
  if (state.installed) {
    if (!state.running) {
      await controlRunnerService("start", platform, home);
    }
    return;
  }
  const bin = opts.runnerBinary ?? defaultRunnerBinary();
  if (!fs.existsSync(bin)) {
    throw new Error(
      `corra-runner not found at ${bin}. Re-run the desktop installer to install it.`,
    );
  }
  fs.mkdirSync(path.dirname(socketPath), { recursive: true, mode: 0o700 });
  const child = spawn(bin, ["--local-socket", socketPath], {
    detached: true,
    stdio: "ignore",
  });
  child.on("error", () => undefined);
  child.unref();
}

export function systemdUnitPath(home = os.homedir()): string {
  return path.join(home, ".config", "systemd", "user", "corra-runner.service");
}

export function launchdPlistPath(home = os.homedir()): string {
  return path.join(home, "Library", "LaunchAgents", "dev.corra.runner.plist");
}

function quoteSystemdArg(arg: string): string {
  if (/^[a-zA-Z0-9_./:@=-]+$/.test(arg)) return arg;
  return `"${arg.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

export function renderSystemdUnit(spec: ServiceUnitSpec): string {
  const execParts = [
    spec.runnerBinary,
    "--hub",
    spec.hubUrl,
    "--token-file",
    spec.tokenFile,
    "--local-socket",
    spec.socketPath,
  ].map(quoteSystemdArg);

  return [
    "[Unit]",
    "Description=Corra local runner daemon",
    "After=network-online.target",
    "Wants=network-online.target",
    "",
    "[Service]",
    "Type=simple",
    `ExecStart=${execParts.join(" ")}`,
    "Restart=always",
    "RestartSec=2",
    "KillMode=process",
    "",
    "[Install]",
    "WantedBy=default.target",
    "",
  ].join("\n");
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

export function renderLaunchdPlist(spec: ServiceUnitSpec): string {
  const args = [
    spec.runnerBinary,
    "--hub",
    spec.hubUrl,
    "--token-file",
    spec.tokenFile,
    "--local-socket",
    spec.socketPath,
  ];
  const log =
    spec.logFile ??
    path.join(os.homedir(), "Library", "Logs", "corra-runner.log");
  const argLines = args
    .map((a) => `    <string>${escapeXml(a)}</string>`)
    .join("\n");
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    "<dict>",
    "  <key>Label</key>",
    "  <string>dev.corra.runner</string>",
    "  <key>ProgramArguments</key>",
    "  <array>",
    argLines,
    "  </array>",
    "  <key>RunAtLoad</key>",
    "  <true/>",
    "  <key>KeepAlive</key>",
    "  <true/>",
    "  <key>StandardOutPath</key>",
    `  <string>${escapeXml(log)}</string>`,
    "  <key>StandardErrorPath</key>",
    `  <string>${escapeXml(log)}</string>`,
    "</dict>",
    "</plist>",
    "",
  ].join("\n");
}

export async function installRunnerService(
  spec: ServiceUnitSpec,
  platform: NodeJS.Platform = process.platform,
  home: string = os.homedir(),
): Promise<{ unitPath: string; started: boolean }> {
  if (platform === "linux") {
    const unit = systemdUnitPath(home);
    fs.mkdirSync(path.dirname(unit), { recursive: true });
    fs.writeFileSync(unit, renderSystemdUnit(spec), { mode: 0o644 });
    try {
      await execFileAsync("systemctl", ["--user", "daemon-reload"]);
      await execFileAsync("systemctl", [
        "--user",
        "enable",
        "corra-runner.service",
      ]);
      await execFileAsync("systemctl", [
        "--user",
        "restart",
        "corra-runner.service",
      ]);
      return { unitPath: unit, started: true };
    } catch {
      return { unitPath: unit, started: false };
    }
  }
  if (platform === "darwin") {
    const plist = launchdPlistPath(home);
    fs.mkdirSync(path.dirname(plist), { recursive: true });
    fs.writeFileSync(plist, renderLaunchdPlist(spec), { mode: 0o644 });
    try {
      await execFileAsync("launchctl", ["unload", plist]).catch(
        () => undefined,
      );
      await execFileAsync("launchctl", ["load", "-w", plist]);
      return { unitPath: plist, started: true };
    } catch {
      return { unitPath: plist, started: false };
    }
  }
  throw new Error(`Unsupported platform for runner service: ${platform}`);
}

export function offlineRunnerPids(
  psOutput: string,
  socketPath: string,
): number[] {
  const pids: number[] = [];
  for (const line of psOutput.split("\n")) {
    const m = line.trim().match(/^(\d+)\s+(.+)$/);
    if (!m) continue;
    const args = m[2];
    const flag = args.search(/\s--/);
    const bin = flag === -1 ? args : args.slice(0, flag);
    if (path.basename(bin) !== "corra-runner") continue;
    const rest = flag === -1 ? "" : args.slice(flag);
    const socketFlag = [
      ` --local-socket ${socketPath}`,
      ` --local-socket=${socketPath}`,
    ].some((f) => rest.endsWith(f) || rest.includes(`${f} `));
    if (!socketFlag) continue;
    if (/\s--hub(\s|=|$)/.test(rest)) continue;
    pids.push(Number(m[1]));
  }
  return pids;
}

export async function stopOfflineRunners(
  socketPath: string,
  opts: {
    listProcesses?: () => Promise<string>;
    kill?: (pid: number, signal: NodeJS.Signals | 0) => void;
    timeoutMs?: number;
  } = {},
): Promise<number[]> {
  const list =
    opts.listProcesses ??
    (async () =>
      (
        await execFileAsync("ps", ["-eo", "pid=,args="], {
          maxBuffer: 16 * 1024 * 1024,
        })
      ).stdout);
  const kill = opts.kill ?? ((pid, sig) => process.kill(pid, sig));
  const pids = offlineRunnerPids(await list(), socketPath);
  const alive = (pid: number) => {
    try {
      kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  };
  for (const pid of pids) {
    try {
      kill(pid, "SIGTERM");
    } catch {}
  }
  const deadline = Date.now() + (opts.timeoutMs ?? 3000);
  while (pids.some(alive) && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 50));
  }
  for (const pid of pids.filter(alive)) {
    try {
      kill(pid, "SIGKILL");
    } catch {}
  }
  return pids;
}

export async function controlRunnerService(
  action: "start" | "stop" | "restart",
  platform: NodeJS.Platform = process.platform,
  home: string = os.homedir(),
): Promise<void> {
  if (platform === "linux") {
    await execFileAsync("systemctl", [
      "--user",
      action,
      "corra-runner.service",
    ]);
    return;
  }
  if (platform === "darwin") {
    const plist = launchdPlistPath(home);
    if (action === "stop") {
      await execFileAsync("launchctl", ["unload", plist]);
    } else if (action === "start") {
      await execFileAsync("launchctl", ["load", "-w", plist]);
    } else {
      await execFileAsync("launchctl", ["unload", plist]).catch(
        () => undefined,
      );
      await execFileAsync("launchctl", ["load", "-w", plist]);
    }
    return;
  }
  throw new Error(`Unsupported platform: ${platform}`);
}

export async function queryRunnerService(
  socketReachable: boolean,
  socketPath: string = defaultLocalSocketPath(),
  platform: NodeJS.Platform = process.platform,
  home: string = os.homedir(),
): Promise<RunnerServiceState> {
  if (platform === "linux") {
    const unitPath = systemdUnitPath(home);
    const installed = fs.existsSync(unitPath);
    let running = false;
    let detail: string | undefined;
    if (installed) {
      try {
        const { stdout } = await execFileAsync("systemctl", [
          "--user",
          "is-active",
          "corra-runner.service",
        ]);
        detail = stdout.trim();
        running = detail === "active";
      } catch (e) {
        detail = (e as { stdout?: string }).stdout?.trim() || "inactive";
      }
    }
    return {
      installed,
      running,
      serviceManager: "systemd",
      unitPath,
      socketPath,
      socketReachable,
      detail,
    };
  }
  if (platform === "darwin") {
    const unitPath = launchdPlistPath(home);
    const installed = fs.existsSync(unitPath);
    let running = false;
    if (installed) {
      try {
        const { stdout } = await execFileAsync("launchctl", [
          "list",
          "dev.corra.runner",
        ]);
        running = stdout.includes("PID");
      } catch {
        running = false;
      }
    }
    return {
      installed,
      running,
      serviceManager: "launchd",
      unitPath,
      socketPath,
      socketReachable,
    };
  }
  return {
    installed: false,
    running: false,
    serviceManager: "none",
    socketPath,
    socketReachable,
  };
}

export async function readRunnerLogs(
  lines = 150,
  platform: NodeJS.Platform = process.platform,
  home: string = os.homedir(),
): Promise<string> {
  if (platform === "linux") {
    try {
      const { stdout } = await execFileAsync("journalctl", [
        "--user",
        "-u",
        "corra-runner.service",
        "-n",
        String(lines),
        "--no-pager",
      ]);
      return stdout;
    } catch {
      return "";
    }
  }
  if (platform === "darwin") {
    const log = path.join(home, "Library", "Logs", "corra-runner.log");
    try {
      const all = fs.readFileSync(log, "utf8").split("\n");
      return all.slice(-lines).join("\n");
    } catch {
      return "";
    }
  }
  return "";
}

export async function pairThisComputer(
  req: PairRequest,
  opts: {
    tokenFile?: string;
    socketPath?: string;
    installService?: boolean;
    fetchImpl?: typeof fetch;
  } = {},
): Promise<PairResult> {
  const fetcher = opts.fetchImpl ?? fetch;
  const hubUrl = req.hubUrl.trim().replace(/\/+$/, "");
  let code = req.code?.trim();
  const runnerBinary =
    opts.installService === false
      ? null
      : (req.runnerBinary ?? defaultRunnerBinary());
  if (runnerBinary && !fs.existsSync(runnerBinary)) {
    throw new Error(
      `corra-runner not found at ${runnerBinary}. Re-run the desktop installer to install it.`,
    );
  }

  if (!code) {
    if (!req.sessionToken) {
      throw new Error("Provide a pairing code or sign in to the hub first");
    }
    const startResp = await fetcher(`${hubUrl}/auth/pair/machine`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${req.sessionToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({ name: req.name || os.hostname() }),
    });
    const startBody = (await startResp.json()) as {
      code?: string;
      error?: string;
    };
    if (!startResp.ok || !startBody.code) {
      throw new Error(
        startBody.error || `Hub refused pairing code (${startResp.status})`,
      );
    }
    code = startBody.code;
  }

  const finishResp = await fetcher(`${hubUrl}/pair/machine`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ code, name: req.name || os.hostname() }),
  });
  const finishBody = (await finishResp.json()) as {
    machine_id?: string;
    name?: string;
    token?: string;
    hub_url?: string;
    error?: string;
  };
  if (!finishResp.ok || !finishBody.token || !finishBody.machine_id) {
    throw new Error(
      finishBody.error || `Pairing failed (${finishResp.status})`,
    );
  }

  const tokenFile = opts.tokenFile ?? defaultTokenFile();
  fs.mkdirSync(path.dirname(tokenFile), { recursive: true, mode: 0o700 });
  fs.writeFileSync(tokenFile, finishBody.token, { mode: 0o600 });

  let serviceInstalled = false;
  if (runnerBinary) {
    const socketPath = opts.socketPath ?? defaultLocalSocketPath();
    const spec = {
      runnerBinary,
      hubUrl: finishBody.hub_url || hubUrl,
      tokenFile,
      socketPath,
    };
    await stopOfflineRunners(socketPath);
    const installed = await installRunnerService(spec);
    serviceInstalled = installed.started;
    if (!installed.started) spawnRunner(spec);
  }

  return {
    machineId: finishBody.machine_id,
    name: finishBody.name || req.name || os.hostname(),
    hubUrl: finishBody.hub_url || hubUrl,
    tokenFile,
    serviceInstalled,
  };
}

function spawnRunner(spec: ServiceUnitSpec): void {
  fs.mkdirSync(path.dirname(spec.socketPath), {
    recursive: true,
    mode: 0o700,
  });
  const child = spawn(
    spec.runnerBinary,
    [
      "--hub",
      spec.hubUrl,
      "--token-file",
      spec.tokenFile,
      "--local-socket",
      spec.socketPath,
    ],
    { detached: true, stdio: "ignore" },
  );
  child.on("error", () => undefined);
  child.unref();
}
