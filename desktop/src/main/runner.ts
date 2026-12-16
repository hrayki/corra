import crypto from "node:crypto";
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
import {
  BUILT_IN_PUBKEY,
  DEFAULT_RELEASES_URL,
  fetchSignedSums,
  validVersion,
  verifySha256Sums,
} from "./updater.ts";

const execFileAsync = promisify(execFile);

export type RunnerPaths = {
  socket: string;
  db: string;
  token?: string;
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

async function runBin(
  bin: string,
  args: string[],
  timeout = 15_000,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  try {
    const { stdout } = await execFileAsync(bin, args, { timeout, env });
    return stdout;
  } catch (e) {
    const err = e as { stderr?: string; message: string };
    throw new Error(err.stderr?.trim().split("\n").at(-1) || err.message);
  }
}

async function run(args: string[], timeout = 15_000): Promise<string> {
  const bin = runnerBinary();
  if (!bin) {
    throw new Error(
      "corra-runner isn't installed. Re-run the desktop installer to install it.",
    );
  }
  return runBin(bin, args, timeout);
}

export type RunnerCheck =
  | { kind: "skipped" }
  | { kind: "kept"; reason: "current" | "paired" }
  | { kind: "installed"; path: string }
  | { kind: "failed"; error: string };

export type RunnerCheckOptions = {
  version: string;
  releasesUrl?: string;
  pubKeyJson?: string;
  env?: NodeJS.ProcessEnv;
  home?: string;
  fetchImpl?: typeof fetch;
};

export async function ensureRunner(
  opts: RunnerCheckOptions,
): Promise<RunnerCheck> {
  if (opts.version === "dev") return { kind: "skipped" };
  const env = opts.env ?? process.env;
  const home = opts.home ?? os.homedir();
  const bin = runnerBinary(env, home);
  if (bin) {
    const kept = await keepReason(bin, opts.version, env);
    if (kept) return { kind: "kept", reason: kept };
  }
  const target =
    env.CORRA_RUNNER_BIN?.trim() ||
    path.join(home, ".local", "bin", "corra-runner");
  try {
    await installRunner(target, opts, env);
    return { kind: "installed", path: target };
  } catch (e) {
    return {
      kind: "failed",
      error: `Couldn't install corra-runner ${opts.version}: ${(e as Error).message}`,
    };
  }
}

async function keepReason(
  bin: string,
  version: string,
  env: NodeJS.ProcessEnv,
): Promise<"current" | "paired" | null> {
  let paths: RunnerPaths;
  try {
    paths = JSON.parse(
      await runBin(bin, ["paths"], 15_000, env),
    ) as RunnerPaths;
  } catch {
    return null;
  }
  const printed = await runBin(bin, ["--version"], 15_000, env).catch(() => "");
  if (printed.trim().split(/\s+/).at(-1) === version) return "current";
  if (paths.token && fs.existsSync(paths.token)) return "paired";
  return null;
}

async function installRunner(
  target: string,
  opts: RunnerCheckOptions,
  env: NodeJS.ProcessEnv,
): Promise<void> {
  if (!validVersion(opts.version)) {
    throw new Error(`invalid version ${opts.version}`);
  }
  const signal = AbortSignal.timeout(300_000);
  const fetchImpl = (url: string) => (opts.fetchImpl ?? fetch)(url, { signal });
  const releases = (
    opts.releasesUrl ??
    env.CORRA_RELEASES ??
    DEFAULT_RELEASES_URL
  ).replace(/\/+$/, "");
  const base = `${releases}/download/${encodeURIComponent(opts.version)}`;
  const sums = await fetchSignedSums(
    fetchImpl,
    base,
    opts.version,
    opts.pubKeyJson ?? env.CORRA_RELEASE_PUBKEY ?? BUILT_IN_PUBKEY,
  );
  const res = await fetchImpl(`${base}/corra-runner`);
  if (!res.ok) {
    throw new Error(`Failed to download corra-runner (${res.status})`);
  }
  const bytes = Buffer.from(await res.arrayBuffer());
  verifySha256Sums(
    sums,
    "corra-runner",
    crypto.createHash("sha256").update(bytes).digest("hex"),
  );
  const next = `${target}.next`;
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.rmSync(next, { force: true });
  try {
    fs.writeFileSync(next, bytes, { mode: 0o755 });
    fs.chmodSync(next, 0o755);
    await runBin(next, ["--version"], 15_000, env);
    fs.renameSync(next, target);
  } catch (e) {
    fs.rmSync(next, { force: true });
    throw e;
  }
}

export async function runnerPaths(): Promise<RunnerPaths> {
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
