import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import type {
  PairRequest,
  PairResult,
  RunnerStatus,
} from "../shared/bridge.ts";

const execFileAsync = promisify(execFile);

export type RunnerPaths = {
  socket: string;
  db: string;
  uploads?: string;
  blobs?: string;
};

export function runnerBinary(
  env: NodeJS.ProcessEnv = process.env,
  home: string = os.homedir(),
): string | null {
  const candidates = [
    env.CORRA_RUNNER_BIN?.trim(),
    path.join(home, ".local", "bin", "corra-runner"),
    "/usr/local/bin/corra-runner",
    "/usr/bin/corra-runner",
  ];
  return candidates.find((c): c is string => !!c && fs.existsSync(c)) ?? null;
}

async function run(args: string[], timeout = 15_000): Promise<string> {
  const bin = runnerBinary();
  if (!bin) {
    throw new Error(
      "corra-runner isn't installed. Re-run the desktop installer to install it.",
    );
  }
  try {
    const { stdout } = await execFileAsync(bin, args, { timeout });
    return stdout;
  } catch (e) {
    const err = e as { stderr?: string; message: string };
    throw new Error(err.stderr?.trim().split("\n").at(-1) || err.message);
  }
}

export async function runnerPaths(): Promise<RunnerPaths | null> {
  if (!runnerBinary()) return null;
  return JSON.parse(await run(["paths"])) as RunnerPaths;
}

export async function runnerStatus(
  socketReachable: boolean,
): Promise<RunnerStatus> {
  if (!runnerBinary()) {
    return { installed: false, running: false, socketReachable };
  }
  const st = JSON.parse(await run(["service", "status", "--json"])) as {
    installed: boolean;
    running: boolean;
    detail: string | null;
  };
  return {
    installed: st.installed,
    running: st.running,
    socketReachable,
    detail: st.detail ?? undefined,
  };
}

export async function startRunner(): Promise<void> {
  await run(["up"]);
}

export async function restartRunner(): Promise<void> {
  await run(["service", "restart"]);
}

export async function pairRunner(req: PairRequest): Promise<PairResult> {
  const args = ["pair", "--hub", req.hubUrl, "--code", req.code, "--json"];
  if (req.name) args.push("--name", req.name);
  const out = JSON.parse(await run([...args, "--service"], 60_000)) as {
    machine_id: string;
    name: string;
    hub_url: string;
    service: boolean;
  };
  return {
    machineId: out.machine_id,
    name: out.name,
    hubUrl: out.hub_url,
    service: out.service,
  };
}
