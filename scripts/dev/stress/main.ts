import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { ACCESS_ACTIONS } from "./access.ts";
import { ACTIONS, remove } from "./actions.ts";
import { calm, checkAll, checkNothingLeft, Growth } from "./checks.ts";
import { warnings } from "./logs.ts";
import { freeMemory, killAll, sleep, why, withEnv } from "./processes.ts";
import { questionsSurvive } from "./survives.ts";
import { hubBack, TROUBLES } from "./trouble.ts";
import { MARK, World } from "./world.ts";

const REPO = path.resolve(import.meta.dirname, "../../..");
const USAGE = `usage: scripts/stress [--seed SEED]... [--seeds N] [--jobs N] [--rounds N] [--steps N]
                      [--minutes N] [--apps N] [--hub-stays] [--until-failure] [--keep] [--no-build]

Runs a hub, machines and apps, and makes trouble. Each round acts, ends the
trouble, waits for calm and checks everything.
  --seed SEED   run this seed; give it again to replay one (default: a new one)
  --seeds N     run N new seeds
  --jobs N      how many seeds run at once (default 1)
  --rounds N    rounds per seed (default 3)
  --steps N     steps per round (default 150)
  --minutes N   go on starting new seeds for this long
  --apps N      browser apps per seed (default 4)
  --hub-stays   never restart the hub, to see what grows in it
  --until-failure  stop every seed once one fails
  --keep        keep the state folder of a seed that passes
  --no-build    use what's built`;

type Args = {
  seeds: string[];
  jobs: number;
  rounds: number;
  steps: number;
  minutes: number;
  apps: number;
  hubStays: boolean;
  untilFailure: boolean;
  keep: boolean;
  build: boolean;
  one: boolean;
  state: string;
  bins: string;
};

const newSeed = () => Math.random().toString(36).slice(2, 8);

function parse(argv: string[]): Args {
  const a: Args = {
    seeds: [],
    jobs: 1,
    rounds: 3,
    steps: 150,
    minutes: 0,
    apps: 4,
    hubStays: false,
    untilFailure: false,
    keep: false,
    build: true,
    one: false,
    state: "",
    bins: "",
  };
  for (let i = 0; i < argv.length; i++) {
    const value = () => {
      const v = argv[++i];
      if (v === undefined) usage();
      return v;
    };
    const number = () => {
      const n = Number(value());
      if (!Number.isFinite(n) || n < 1) usage();
      return n;
    };
    switch (argv[i]) {
      case "--seed":
        a.seeds.push(value());
        break;
      case "--seeds":
        a.seeds.push(...Array.from({ length: number() }, newSeed));
        break;
      case "--jobs":
        a.jobs = number();
        break;
      case "--rounds":
        a.rounds = number();
        break;
      case "--steps":
        a.steps = number();
        break;
      case "--minutes":
        a.minutes = number();
        break;
      case "--apps":
        a.apps = number();
        break;
      case "--hub-stays":
        a.hubStays = true;
        break;
      case "--until-failure":
        a.untilFailure = true;
        break;
      case "--keep":
        a.keep = true;
        break;
      case "--no-build":
        a.build = false;
        break;
      case "--one":
        a.one = true;
        a.state = value();
        a.bins = value();
        break;
      default:
        usage();
    }
  }
  if (!a.seeds.length) a.seeds.push(newSeed());
  return a;
}

function usage(): never {
  console.error(USAGE);
  process.exit(2);
}

function build(wanted: boolean): string {
  if (wanted) {
    console.log("building corra-hub and corra-runner");
    execFileSync(
      "cargo",
      ["build", "-q", "-p", "corra-hub", "-p", "corra-runner"],
      {
        cwd: REPO,
        stdio: "inherit",
      },
    );
  }
  const meta = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
      cwd: REPO,
      encoding: "utf8",
      maxBuffer: 1 << 28,
    }),
  );
  const bins = fs.mkdtempSync(path.join(os.tmpdir(), "corra-stress-bin."));
  for (const name of ["corra-hub", "corra-runner"])
    execFileSync("strip", [
      "--strip-debug",
      "-o",
      path.join(bins, name),
      path.join(meta.target_directory, "debug", name),
    ]);
  return bins;
}

async function round(w: World, n: number, a: Args, growth: Growth) {
  const running = new Map<Promise<void>, string>();
  const base = w.random.fork(`round ${n}`);
  const troubles = TROUBLES.filter(
    ([, [name]]) => !a.hubStays || name !== "hub goes",
  );
  const began = Date.now();
  for (let i = 1; i <= a.steps; i++) {
    const r = base.fork(i);
    const step = `${n}.${i}`;
    w.step = step;
    await sleep(
      r.weighted([
        [5, 0],
        [5, 60],
        [6, 250],
        [4, 900],
        [1, 4000],
      ]),
    );
    while (running.size > 80) await Promise.race(running.keys());
    const isTrouble = i > 8 && r.chance(0.16);
    const [name, act] =
      w.watch.threads().length < 6 && r.chance(0.5)
        ? ACTIONS[0][1]
        : isTrouble
          ? r.weighted(troubles)
          : r.weighted([...ACTIONS, ...ACCESS_ACTIONS]);
    if (isTrouble) w.troubles++;
    else w.actions++;
    const app = r.pick(w.apps)!;
    const doing = (
      act as (
        w: World,
        r: unknown,
        app: unknown,
        step: string,
      ) => Promise<string>
    )(w, r, app, step)
      .then(
        (said) => {
          w.ledger.count(name);
          w.note(`${step} ${app.name} ${name}: ${said}`);
        },
        (e) => {
          w.ledger.count(`${name} refused`);
          w.note(`${step} ${app.name} ${name} refused: ${why(e)}`);
        },
      )
      .finally(() => running.delete(doing));
    running.set(doing, `${step} ${name} by ${app.name}`);
  }
  const acted = Date.now() - began;
  w.note(`round ${n}: the trouble ends`);
  await hubBack(w);
  w.endTroubles();
  const settled = await calm(w, () => [...running.values()]);
  if (settled) await checkAll(w);
  w.ledger.endExcuses();
  if (!w.violations.length && !a.hubStays) await questionsSurvive(w);
  const size = growth.sample(w);
  console.log(
    `${a.seeds[0]} round ${n}: acted ${Math.round(acted / 1000)} s, settled and checked in ${Math.round((Date.now() - began - acted) / 1000)} s; ${w.watch.threads().length} threads, ${w.cloud.live().length} machines; ${size}; ${freeMemory()} MB free`,
  );
}

async function tidy(w: World) {
  const old = w.watch.threads().slice(0, -12);
  for (const t of old)
    await remove(w, w.watch, t.id).catch((e) => w.note(`tidying: ${why(e)}`));
  w.ledger.forget(new Set(old.map((t) => t.id)));
}

async function runOne(a: Args): Promise<number> {
  const seed = a.seeds[0];
  const w = new World({
    seed,
    state: a.state,
    bins: {
      hub: path.join(a.bins, "corra-hub"),
      runner: path.join(a.bins, "corra-runner"),
    },
    apps: a.apps,
  });
  const growth = new Growth();
  const quietly = console.warn;
  console.warn = (...said: unknown[]) =>
    w.note(
      `app: ${said.map((s) => (s instanceof Error ? s.message : String(s))).join(" ")}`,
    );
  process.on("unhandledRejection", (e) => w.note(`unhandled: ${why(e)}`));
  try {
    await w.start();
    for (let n = 1; n <= a.rounds && !w.violations.length; n++) {
      await round(w, n, a, growth);
      if (!w.violations.length && n < a.rounds) await tidy(w);
    }
    if (!w.violations.length) await checkNothingLeft(w);
  } catch (e) {
    w.fail(
      "the stress test itself",
      e instanceof Error ? (e.stack ?? e.message) : String(e),
    );
  }
  console.warn = quietly;
  await w.close().catch((e) => w.fail("closing", why(e)));
  await killAll(w.processes).catch((e) => w.fail("closing", why(e)));
  fs.writeFileSync(
    path.join(w.logs, "summary.json"),
    JSON.stringify(
      {
        seed,
        actions: w.actions,
        troubles: w.troubles,
        hubStarts: w.hub?.starts ?? 0,
        tally: Object.fromEntries([...w.ledger.tally].sort()),
        warnings: Object.fromEntries(
          [...warnings].sort(([, x], [, y]) => y - x),
        ),
        violations: w.violations,
      },
      null,
      2,
    ),
  );
  for (const v of w.violations)
    console.log(`${seed} BROKEN at step ${w.step}: ${v.what}: ${v.detail}`);
  return w.violations.length ? 1 : 0;
}

async function runAll(a: Args): Promise<number> {
  const bins = build(a.build);
  const began = Date.now();
  const waiting = [...a.seeds];
  const failed: string[] = [];
  let [ran, actions, troubles, restarts] = [0, 0, 0, 0];
  const children = new Map<ReturnType<typeof spawn>, string>();
  let stopped = false;
  const totals = () =>
    console.log(
      `${ran} seeds, ${failed.length} failed${failed.length ? ` (${failed.join(", ")})` : ""}; ${actions} actions, ${troubles} troubles, ${restarts} hub restarts in ${Math.round((Date.now() - began) / 60_000)} minutes`,
    );
  const stopAll = async (code: number) => {
    stopped = true;
    const states = [...children.values()];
    for (const c of children.keys()) c.kill("SIGKILL");
    for (const state of states) {
      await killAll(() => withEnv(MARK, state));
      console.log(`stopped the seed in ${state}`);
    }
    fs.rmSync(bins, { recursive: true, force: true });
    totals();
    process.exit(code);
  };
  for (const sig of ["SIGINT", "SIGTERM"] as const)
    process.on(sig, () => void stopAll(130));
  const worker = async () => {
    for (;;) {
      const more = Date.now() - began < a.minutes * 60_000;
      const seed = waiting.shift() ?? (more ? newSeed() : undefined);
      if (!seed) return;
      const state = fs.mkdtempSync(
        path.join(os.tmpdir(), `corra-stress.${seed}.`),
      );
      console.log(`${seed} starts in ${state}`);
      const child = spawn(
        process.execPath,
        [
          "--conditions=browser",
          "--disable-warning=ExperimentalWarning",
          import.meta.filename,
          "--one",
          state,
          bins,
          "--seed",
          seed,
          "--rounds",
          String(a.rounds),
          "--steps",
          String(a.steps),
          "--apps",
          String(a.apps),
          ...(a.hubStays ? ["--hub-stays"] : []),
        ],
        { stdio: "inherit" },
      );
      children.set(child, state);
      const code = await new Promise<number>((ok) =>
        child.on("exit", (c) => ok(c ?? 1)),
      );
      children.delete(child);
      if (stopped) await new Promise(() => {});
      ran++;
      try {
        const s = JSON.parse(
          fs.readFileSync(path.join(state, "logs/summary.json"), "utf8"),
        );
        actions += s.actions;
        troubles += s.troubles;
        restarts += s.hubStarts - 1;
      } catch (e) {
        console.log(`${seed} left no summary: ${why(e)}`);
      }
      if (code) {
        failed.push(seed);
        console.log(
          `${seed} FAILED; replay it with scripts/stress --seed ${seed} --rounds ${a.rounds} --steps ${a.steps} --apps ${a.apps}${a.hubStays ? " --hub-stays" : ""}; its logs and database are in ${state}`,
        );
        if (a.untilFailure) await stopAll(1);
      } else {
        console.log(`${seed} passed`);
        if (!a.keep) fs.rmSync(state, { recursive: true, force: true });
      }
    }
  };
  await Promise.all(Array.from({ length: a.jobs }, worker));
  fs.rmSync(bins, { recursive: true, force: true });
  totals();
  return failed.length ? 1 : 0;
}

const args = parse(process.argv.slice(2));
process.exit(await (args.one ? runOne(args) : runAll(args)));
