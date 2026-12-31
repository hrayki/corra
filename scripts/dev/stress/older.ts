import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createHash } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { answerAll } from "./actions.ts";
import { uuid7 } from "./app.ts";
import { build } from "./build.ts";
import { killAll, why, withEnv } from "./processes.ts";
import { MARK, until, World } from "./world.ts";

const REPO = "https://github.com/hrayki/corra";
const USAGE = `usage: scripts/older-runners [--version VERSION]... [--keep] [--no-build]

Runs the hub built here with a computer whose runner is from one of the last two
releases and can't update, as Desktop uses it, then lets that runner update.
  --version VERSION  try this release's runner instead, like v0.29.0
  --keep             keep the state folder of a version that passes
  --no-build         use what's built`;

const HOLDS_BACK = "CORRA_REQUIRE_SIGNED";
const DROPPED =
  /bad (hub app|hub|app) message|couldn't unpack a hub app message/;

type Args = {
  versions: string[];
  keep: boolean;
  build: boolean;
  one?: { state: string; hub: string; older: string; newer: string };
};

function parse(argv: string[]): Args {
  const a: Args = { versions: [], keep: false, build: true };
  const value = () => {
    const v = argv.shift();
    if (v === undefined) usage();
    return v;
  };
  while (argv.length) {
    const arg = argv.shift();
    if (arg === "--version") a.versions.push(value());
    else if (arg === "--keep") a.keep = true;
    else if (arg === "--no-build") a.build = false;
    else if (arg === "--one")
      a.one = {
        state: value(),
        hub: value(),
        older: value(),
        newer: value(),
      };
    else usage();
  }
  return a;
}

function usage(): never {
  console.error(USAGE);
  process.exit(2);
}

function lastReleases(n: number): string[] {
  const numbers = (tag: string) => tag.slice(1).split(".").map(Number);
  return execFileSync("git", ["ls-remote", "--tags", "--refs", REPO, "v*"], {
    encoding: "utf8",
  })
    .split("\n")
    .flatMap((line) => line.match(/refs\/tags\/(v\d+\.\d+\.\d+)$/)?.[1] ?? [])
    .sort((a, b) => {
      const [x, y] = [numbers(a), numbers(b)];
      return y[0] - x[0] || y[1] - x[1] || y[2] - x[2];
    })
    .slice(0, n);
}

async function runnerOf(version: string, folder: string): Promise<string> {
  const get = async (name: string) => {
    const url = `${REPO}/releases/download/${version}/${name}`;
    const r = await fetch(url, { signal: AbortSignal.timeout(120_000) });
    if (!r.ok) throw new Error(`${url} answered ${r.status}`);
    return Buffer.from(await r.arrayBuffer());
  };
  const [runner, sums] = await Promise.all([
    get("corra-runner"),
    get("SHA256SUMS"),
  ]);
  const sum = createHash("sha256").update(runner).digest("hex");
  if (!sums.toString().includes(`${sum}  corra-runner\n`))
    throw new Error(`the runner of ${version} isn't the one in its SHA256SUMS`);
  const file = path.join(folder, version);
  fs.writeFileSync(file, runner, { mode: 0o755 });
  return file;
}

function dropped(logs: string): string[] {
  return fs
    .readdirSync(logs)
    .filter((name) => name.endsWith(".log") && name !== "hub.log")
    .flatMap((name) =>
      fs
        .readFileSync(path.join(logs, name), "utf8")
        .split("\n")
        .filter((line) => DROPPED.test(line))
        .map((line) => `${name}: ${line.slice(0, 300)}`),
    );
}

async function talk(w: World, project: string, turns: string[]) {
  const { desk } = w;
  const thread = uuid7();
  await desk.call({
    op: "create_thread",
    project,
    agent: "claude",
    settings: {},
    input: [{ type: "text", text: turns[0] }],
    client_id: thread,
  });
  desk.open(thread);
  await answered(w, thread, 1);
  for (const [i, text] of turns.slice(1).entries()) {
    await desk.send(thread, text, false);
    await answered(w, thread, i + 2);
  }
  return thread;
}

async function answered(w: World, thread: string, turns: number) {
  const done = () =>
    w.desk.eventsOf(thread).filter((e) => e.kind === "turn_completed").length;
  await until(`answer ${turns} in ${thread}`, 60_000, async () => {
    if (w.desk.state.threads[thread]?.status === "waiting")
      await answerAll(w.desk, thread, w.desk.eventsOf(thread), true).catch(
        (e) => w.note(`answering: ${why(e)}`),
      );
    return done() >= turns;
  });
}

async function runOne(version: string, at: NonNullable<Args["one"]>) {
  const w = new World({
    seed: version,
    state: at.state,
    bins: { hub: at.hub, runner: at.newer },
    apps: 0,
    computer: { runner: at.older, env: { [HOLDS_BACK]: "1" } },
  });
  console.warn = (...said: unknown[]) => w.note(`app: ${said.join(" ")}`);
  const step = async (what: string, act: () => Promise<unknown>) => {
    const began = Date.now();
    await act();
    const took = ((Date.now() - began) / 1000).toFixed(1);
    console.log(`  ok ${version}: ${what} (${took} s)`);
  };
  const reached = () =>
    until("Desktop to hear the hub", 30_000, () => {
      return w.desk.atHub && !!w.desk.state.settings;
    });
  const current = () => {
    const m = w.watch.state.machines[w.computer.machine];
    return m?.status === "connected" && !m.update_pending;
  };
  const everywhere: string[] = [];
  try {
    await step("connects Desktop to the new hub", async () => {
      await w.start();
      await reached();
    });
    await step("lists the speech model someone picks", async () => {
      const change = { speech_model: "qwen" } as const;
      await w.watch.call({ op: "set_settings", settings: change });
      const picked = () => w.desk.state.settings?.speech_model;
      await until("Desktop to hear of it", 10_000, () => picked() !== "nano");
      const listed = w.desk.state.speech?.sizes.map((s) => s.model);
      assert.ok(listed?.includes(picked()!), `${picked()} of ${listed}`);
    });
    await step("runs threads in the cloud and on the computer", async () => {
      const turns = ["echo hello", "question", "approve", "agent"];
      const places = [w.projects[0], w.projects.at(-1)!];
      everywhere.push(
        ...(await Promise.all(places.map((p) => talk(w, p.id, turns)))),
      );
    });
    await step("drops nothing Desktop and the hub say", async () => {
      const lost = dropped(w.logs);
      if (lost.length) throw new Error(lost.join("\n"));
      if (current()) throw new Error("the older runner updated too early");
    });
    await step("updates to the new runner, and Desktop goes on", async () => {
      const machine = w.computer.machine;
      const connected = (yes: boolean) =>
        until(`a runner ${yes ? "here" : "gone"}`, 30_000, () => {
          const status = w.watch.state.machines[machine]?.status;
          return (status === "connected") === yes;
        });
      await w.computer.off(true);
      await connected(false);
      delete w.computerEnv[HOLDS_BACK];
      w.computer.start();
      await connected(true);
      if (!current()) await w.watch.call({ op: "update_runner", machine });
      await until("the computer's new runner", 60_000, current);
      await reached();
      await Promise.all(
        everywhere.map(async (thread) => {
          await w.desk.send(thread, "echo still here", false);
          await answered(w, thread, 5);
        }),
      );
    });
  } catch (e) {
    w.fail(version, why(e));
    console.log(`FAILED ${version}: ${why(e)}`);
  }
  await w.close().catch((e) => w.fail("closing", why(e)));
  await killAll(w.processes);
  return w.violations.length ? 1 : 0;
}

async function runAll(a: Args): Promise<number> {
  const versions = a.versions.length ? a.versions : lastReleases(2);
  const bins = build(a.build);
  const states = new Set<string>();
  const stop = async () => {
    for (const state of states) await killAll(() => withEnv(MARK, state));
    fs.rmSync(bins, { recursive: true, force: true });
    process.exit(130);
  };
  for (const sig of ["SIGINT", "SIGTERM"] as const)
    process.on(sig, () => void stop());
  const codes = await Promise.all(
    versions.map(async (version) => {
      const older = await runnerOf(version, bins);
      const state = fs.mkdtempSync(
        path.join(os.tmpdir(), `corra-older.${version}.`),
      );
      states.add(state);
      const child = spawn(
        process.execPath,
        [
          "--conditions=browser",
          "--disable-warning=ExperimentalWarning",
          import.meta.filename,
          "--version",
          version,
          "--one",
          state,
          path.join(bins, "corra-hub"),
          older,
          path.join(bins, "corra-runner"),
        ],
        { stdio: "inherit" },
      );
      const code = await new Promise<number>((ok) =>
        child.on("exit", (c) => ok(c ?? 1)),
      );
      if (code) console.log(`${version}'s logs are in ${state}`);
      else if (!a.keep) fs.rmSync(state, { recursive: true, force: true });
      return code;
    }),
  );
  fs.rmSync(bins, { recursive: true, force: true });
  const failed = codes.filter(Boolean).length;
  console.log(
    failed
      ? `${failed} of ${versions.length} older runners failed`
      : `the runners of ${versions.join(" and ")} work with this hub`,
  );
  return failed ? 1 : 0;
}

const args = parse(process.argv.slice(2));
process.exit(
  await (args.one ? runOne(args.versions[0], args.one) : runAll(args)),
);
