import type { Link } from "./link.ts";
import { sleep } from "./processes.ts";
import type { Random } from "./random.ts";
import { until, type World } from "./world.ts";

type Trouble = (w: World, r: Random) => Promise<string>;

function linkTrouble(w: World, r: Random, link: Link, whose: string): string {
  const ms = r.int(500, 50_000);
  const undo = () => link.heal();
  switch (r.int(0, 6)) {
    case 0:
    case 1:
      link.cut();
      return `cut ${whose}`;
    case 2: {
      const side = r.pick(["near", "far"] as const)!;
      link.cutHalf(side);
      return `cut only the ${side} side of ${whose}`;
    }
    case 3: {
      const ways = r.pick([["up"], ["down"], ["up", "down"]] as const)!;
      link.stall(...ways);
      w.after(ms, `stall of ${whose}`, undo);
      return `stalled ${whose} ${ways.join("+")} for ${ms} ms`;
    }
    case 4:
    case 5: {
      const [delay, rate] = [r.int(20, 400), r.int(20, 500) * 1024];
      link.slow(delay, rate);
      w.after(ms, `slowness of ${whose}`, undo);
      return `slowed ${whose} by ${delay} ms for ${ms} ms`;
    }
    default:
      link.refuses = true;
      link.cut();
      w.after(ms, `refusals of ${whose}`, undo);
      return `refuses ${whose} for ${ms} ms`;
  }
}

const machineLink: Trouble = async (w, r) => {
  const box = r.pick(w.cloud.live().filter((b) => b.status === "running"));
  if (!box) return "no machine is awake";
  return linkTrouble(w, r, box.link, `${box.name}'s link`);
};

const computerLink: Trouble = async (w, r) =>
  linkTrouble(w, r, w.computer.link, "the computer's link");

const appLink: Trouble = async (w, r) => {
  const app = r.pick(w.apps)!;
  return linkTrouble(w, r, app.link, `${app.name}'s link`);
};

const crash: Trouble = async (w, r) => {
  const box = r.pick(w.cloud.live().filter((b) => b.status === "running"));
  if (!box) return "no machine is awake";
  w.disturbed.push({ what: `machine ${box.machine}`, at: Date.now() });
  const how = r.weighted([
    [5, "reboot"],
    [1.5, "lose"],
    [2.3, "crash and stop"],
    [0.1, "crash"],
  ]);
  if (how === "reboot") await w.cloud.reboot(box);
  else if (how === "lose") await w.cloud.lose(box);
  else {
    w.cloud.crashRunner(box);
    if (how === "crash and stop")
      w.after(r.int(0, 5000), `${box.name} running without a runner`, () => {
        void w.cloud.reboot(box);
      });
  }
  return `${how}: ${box.name}`;
};

const computerGoes: Trouble = async (w, r) => {
  const c = w.computer;
  if (!c.on || c.asleep) return "the computer is already away";
  w.disturbed.push({ what: `machine ${c.machine}`, at: Date.now() });
  const ms = r.int(500, 60_000);
  switch (r.int(0, 3)) {
    case 0:
      c.suspend();
      w.after(ms, "the computer's sleep", () => c.wake());
      return `suspended the computer for ${ms} ms`;
    case 1:
      c.crash();
      return "crashed the computer's runner";
    default: {
      const politely = r.chance(0.5);
      await c.off(politely);
      w.after(ms, "the computer being off", () => c.start());
      return `turned the computer off${politely ? "" : " hard"} for ${ms} ms`;
    }
  }
};

const provider: Trouble = async (w, r) => {
  const ms = r.int(3000, 45_000);
  const mood = r.pick([
    { late: 6000 },
    { fails: 0.5 },
    { liesAfter: 0.4 },
    { hangs: 0.3 },
    { full: true },
    { fails: 0.2, liesAfter: 0.2, late: 3000, hangs: 0.1 },
  ])!;
  w.cloud.calm();
  Object.assign(w.cloud.mood, mood);
  w.after(ms, "the provider's trouble", () => w.cloud.calm());
  return `the provider is ${JSON.stringify(mood)} for ${ms} ms`;
};

const hubGoes: Trouble = async (w, r) => {
  if (w.hubBusy) return "the hub is already going";
  w.hubBusy = true;
  try {
    const how = r.weighted([
      [4, "SIGTERM"],
      [4, "SIGKILL"],
      [2, "update"],
    ] as const);
    const away = r.pick([0, 0, 300, 2000, 8000])!;
    const took = await w.hub.stop(how === "SIGKILL" ? "SIGKILL" : "SIGTERM");
    w.note(`the hub stopped in ${took} ms`);
    if (took > 9000) w.fail("a slow stop", `the hub took ${took} ms to stop`);
    if (how === "update") w.hub.newer();
    await sleep(away);
    await w.hub.start();
    return `the hub went with ${how} and was back after ${away} ms`;
  } finally {
    w.hubBusy = false;
  }
};

const reload: Trouble = async (w, r) => {
  const at = r.int(0, w.apps.length - 1);
  const old = w.apps[at];
  if (old === w.desk) {
    await old.boot();
    return `${old.name} was reloaded in place`;
  }
  const next = await w.newApp("web");
  w.apps[at] = next;
  for (const t of old.opened) next.open(t);
  w.ledger.returned.push(...old.given());
  old.close();
  return `${old.name} was closed and ${next.name} opened`;
};

const flood: Trouble = async (w, r) => {
  const app = r.pick(w.apps)!;
  const t = r.pick(app.threads().filter((x) => !x.settled_at && !x.hidden_at));
  if (!t) return "no thread";
  const { say } = await import("./actions.ts");
  const said = await Promise.allSettled(
    Array.from({ length: 25 }, (_, i) =>
      say(w, app, `${w.step}.${i}`, t.id, "echo", true),
    ),
  );
  return `flooded ${t.id.slice(-6)}: ${said.filter((s) => s.status === "fulfilled").length} of 25 went`;
};

export const TROUBLES: readonly (readonly [
  number,
  readonly [string, Trouble],
])[] = [
  [8, ["machine link", machineLink]],
  [4, ["computer link", computerLink]],
  [5, ["app link", appLink]],
  [3, ["machine crash", crash]],
  [3, ["computer goes", computerGoes]],
  [4, ["provider", provider]],
  [2.5, ["hub goes", hubGoes]],
  [1, ["app reload", reload]],
  [0.7, ["flood", flood]],
];

export async function hubBack(w: World) {
  await until("the hub to be back", 90_000, () => !w.hubBusy && w.hub.up);
}
