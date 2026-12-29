import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import type { Thread } from "../../../web/src/proto/Thread.ts";
import { uuid7, type App } from "./app.ts";
import type { Kind } from "./ledger.ts";
import type { Random } from "./random.ts";
import { sleep, why } from "./processes.ts";
import { until, type World } from "./world.ts";
import { randomUUID } from "node:crypto";
import { crc32, deflateSync } from "node:zlib";
import type { InputPart } from "../../../web/src/proto/InputPart.ts";

export type Act = (
  w: World,
  r: Random,
  app: App,
  step: string,
) => Promise<string>;

export const ACCESS = "access.request";

const open = (t: Thread) => !t.settled_at && !t.hidden_at;

export function some(
  app: App,
  r: Random,
  fits: (t: Thread) => boolean = open,
): Thread | undefined {
  const all = app.threads().filter(fits);
  const recent = all.slice(-8);
  return r.pick(r.chance(0.8) ? recent : all);
}

export const busy = (t: Thread) =>
  ["running", "waiting", "starting"].includes(t.status);

export async function say(
  w: World,
  app: App,
  step: string,
  thread: string,
  kind: Kind,
  queue: boolean,
  words = 0,
  raw?: string,
  files: InputPart[] = [],
): Promise<string> {
  const mark = w.ledger.mark(step);
  const text = raw ? raw : w.ledger.text(kind, mark, words);
  const m = w.ledger.begin({
    id: randomUUID(),
    mark: raw ? raw : mark,
    text,
    kind,
    thread,
    step,
    app: app.name,
    queue,
  });
  try {
    const r = await app.send(thread, text, queue, m.id, files);
    m.accepted = "yes";
    m.queued = r.queued;
    m.answeredAt = Date.now();
    return `${mark} to ${thread.slice(-6)} ${r.queued ? "queued" : "taken"}`;
  } catch (e) {
    m.accepted = app.closed ? "unknown" : "no";
    m.answeredAt = Date.now();
    m.refusal = why(e);
    throw e;
  }
}

const saying =
  (kind: Kind, words?: (r: Random) => number): Act =>
  async (w, r, app, step) => {
    const t = some(app, r);
    if (!t) return "no thread";
    return say(w, app, step, t.id, kind, busy(t), words?.(r) ?? 0);
  };

const create =
  (fresh: boolean): Act =>
  async (w, r, app, step) => {
    const project = r.pick(fresh ? w.projects.slice(0, 2) : w.projects)!;
    const mark = w.ledger.mark(step);
    const kind = r.weighted<Kind>([
      [6, "echo"],
      [3, "steps"],
      [1, "question"],
    ]);
    const text = w.ledger.text(kind, mark, r.chance(0.2) ? 300 : 0);
    const id = uuid7();
    const m = w.ledger.begin({
      id,
      mark,
      text,
      kind,
      thread: id,
      step,
      app: app.name,
      queue: false,
    });
    try {
      await app.call({
        op: "create_thread",
        project: project.id,
        agent: "claude",
        settings: r.chance(0.3) ? { permission_mode: "bypassPermissions" } : {},
        input: [{ type: "text", text }],
        client_id: id,
        ...(fresh ? { fresh: true, max_hours: 1 } : {}),
      });
      m.accepted = "yes";
      m.answeredAt = Date.now();
      if (r.chance(0.7)) app.open(id);
      return `${mark} makes ${id.slice(-6)} in ${project.name}`;
    } catch (e) {
      m.accepted = app.closed ? "unknown" : "no";
      m.refusal = why(e);
      throw e;
    }
  };

function picture(r: Random): Buffer<ArrayBuffer> {
  const side = r.int(8, 400);
  const rows = Buffer.alloc(side * (1 + side * 3));
  for (let i = 0; i < rows.length; i++)
    rows[i] = i % (1 + side * 3) ? r.int(0, 255) : 0;
  const chunk = (kind: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(kind), data]);
    const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
    size.writeUInt32BE(data.length);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([size, body, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(side, 0);
  head.writeUInt32BE(side, 4);
  head.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", head),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const attach: Act = async (w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const n = r.int(1, 3);
  const files = await Promise.all(
    Array.from({ length: n }, (_, i) =>
      r.chance(0.7)
        ? app.upload(t.id, `picture-${i}.png`, picture(r), "image/png")
        : app.upload(t.id, `notes-${i}.txt`, Buffer.from(`notes ${step}`)),
    ),
  );
  const queue = busy(t);
  return say(w, app, step, t.id, "echo", queue, 0, undefined, files);
};

const burst: Act = async (w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const n = r.int(2, 6);
  const said = await Promise.allSettled(
    Array.from({ length: n }, (_, i) => {
      const from = r.chance(0.5) ? app : r.pick(w.apps)!;
      return say(w, from, `${step}.${i}`, t.id, "echo", r.chance(0.5));
    }),
  );
  return `${n} at once to ${t.id.slice(-6)}: ${said.filter((s) => s.status === "fulfilled").length} went`;
};

async function excusing<T>(
  w: World,
  thread: string,
  reason: string,
  act: () => Promise<T>,
): Promise<T> {
  const x = w.ledger.excuse(thread, reason);
  const done = await act();
  x.until = Date.now();
  return done;
}

const stop: Act = async (w, r, app) => {
  const t = some(app, r, (x) => open(x) && busy(x));
  if (!t) return "nothing runs";
  const x = w.ledger.excuse(t.id, "stopped");
  x.until = x.from - 1;
  await app.stop(t.id);
  return `stopped ${t.id.slice(-6)}`;
};

function nestedIn(w: World, thread: string): string[] {
  return w.watch
    .threads()
    .filter((t) => t.nested && t.started_by === thread)
    .flatMap((t) => [t.id, ...nestedIn(w, t.id)]);
}

const settle: Act = async (w, r, app) => {
  const t = some(app, r, (x) => open(x) && (r.chance(0.3) || !busy(x)));
  if (!t) return "no thread";
  const nested = nestedIn(w, t.id).map((id) =>
    w.ledger.excuse(id, "settled with its parent"),
  );
  await excusing(w, t.id, "settled", () =>
    app.call({ op: "update_thread", thread: t.id, settled: true }),
  );
  for (const x of nested) x.until = Date.now();
  return `settled ${t.id.slice(-6)}`;
};

const reopen: Act = async (_w, r, app) => {
  const t = some(app, r, (x) => !open(x));
  if (!t) return "nothing is settled";
  await app.call({
    op: "update_thread",
    thread: t.id,
    settled: false,
    hidden: false,
  });
  return `reopened ${t.id.slice(-6)}`;
};

export async function remove(w: World, app: App, thread: string) {
  const nested = nestedIn(w, thread);
  for (const id of nested) w.ledger.excuse(id, "deleted with its parent");
  await excusing(w, thread, "deleted", async () => {
    await app.call({ op: "update_thread", thread, hidden: true });
    await app.call({ op: "delete_thread", thread });
  });
  for (const id of [thread, ...nested]) w.ledger.deleted.add(id);
}

const erase: Act = async (w, r, app) => {
  const t = some(app, r, () => true);
  if (!t) return "no thread";
  if (r.chance(0.3)) {
    await excusing(w, t.id, "hidden", () =>
      app.call({ op: "update_thread", thread: t.id, hidden: true }),
    );
    return `put ${t.id.slice(-6)} in the trash`;
  }
  await remove(w, app, t.id);
  return `deleted ${t.id.slice(-6)}`;
};

const rename: Act = async (_w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const change = r.chance(0.6)
    ? { title: `named at ${step}` }
    : { pinned: !t.pinned_at };
  await app.call({ op: "update_thread", thread: t.id, ...change });
  return `${JSON.stringify(change)} on ${t.id.slice(-6)}`;
};

const turnsOf = (events: StoredEvent[]) =>
  events.flatMap((e) => (e.kind === "turn_completed" ? [e.turn] : []));

const fork: Act = async (_w, r, app) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const turn = r.chance(0.5) ? undefined : r.pick(turnsOf(app.eventsOf(t.id)));
  const n = await app.call({ op: "fork_thread", thread: t.id, turn });
  return `forked ${t.id.slice(-6)} as ${n.id.slice(-6)}`;
};

const rewind: Act = async (w, r, app) => {
  const t = some(app, r, (x) => open(x) && !busy(x) && app.opened.has(x.id));
  const turn = t && r.pick(turnsOf(app.eventsOf(t.id)));
  if (!t || !turn) return "nothing to rewind";
  await excusing(w, t.id, "rewound", () =>
    app.call({ op: "rewind_thread", thread: t.id, turn }),
  );
  return `rewound ${t.id.slice(-6)} to ${turn.slice(-6)}`;
};

export function openRequests(events: StoredEvent[]) {
  const left = new Map<
    string,
    Extract<StoredEvent, { kind: "request" }>["request"]
  >();
  for (const e of events) {
    if (e.kind === "request") left.set(e.id, e.request);
    if (e.kind === "request_resolved") left.delete(e.id);
  }
  return left;
}

export async function answerAll(
  app: App,
  thread: string,
  events: StoredEvent[],
  allow: boolean,
): Promise<number> {
  let n = 0;
  for (const [request, asked] of openRequests(events)) {
    if (asked.type === "hub_action" && asked.action === ACCESS) continue;
    await app.call({
      op: "respond",
      thread,
      request,
      response:
        asked.type === "question"
          ? {
              type: "answers",
              answers: asked.questions.map((q) => [q.options[0]?.label ?? "a"]),
            }
          : allow
            ? { type: "allow", always: false }
            : { type: "deny", message: "no" },
    });
    n++;
  }
  return n;
}

const answer: Act = async (_w, r, app) => {
  const t = some(app, r, (x) => x.status === "waiting");
  if (!t) return "nothing waits";
  app.open(t.id);
  const n = await answerAll(app, t.id, app.eventsOf(t.id), r.chance(0.7));
  return `answered ${n} of ${t.id.slice(-6)}`;
};

const unqueue: Act = async (w, r, app) => {
  const all = Object.entries(app.state.queues).filter(([, l]) => l.length);
  const [thread, list] = r.pick(all) ?? [];
  const item = r.pick(list ?? []);
  if (!thread || !item) return "nothing is queued";
  const sends = r.chance(0.7);
  const m = w.ledger.messages.find((x) => x.id === item.id);
  if (m) m.moved = true;
  const act = () =>
    app.call({ op: "unqueue", thread, item: item.id, send: sends });
  if (sends) await act();
  else await excusing(w, thread, "taken off the queue", act);
  return `${sends ? "sent" : "dropped"} a queued message of ${thread.slice(-6)}`;
};

const takeBack: Act = async (w, r, app, step) => {
  const away = (t: Thread) => t.machine !== w.computer.machine;
  const t = some(app, r, (x) => open(x) && (!app.desktop || away(x)));
  if (!t || !app.atHub) return "no thread, or no hub to lose";
  const links = app.desktop ? [w.computer.link, app.link] : [app.link];
  if (links.some((l) => l.refuses || l.stalled.size))
    return "its link is in trouble";
  for (const l of links) {
    l.refuses = true;
    l.cut();
  }
  try {
    await until("the app to lose the hub", 10_000, () => !app.atHub);
    const n = w.ledger.messages.length;
    const said = say(w, app, step, t.id, "echo", busy(t)).catch(why);
    const m = w.ledger.messages[n];
    let refused = "";
    void said.then((x) => (refused = x));
    const patience = r.pick([0, 1500, 15_000]) ?? 0;
    await until("the message to wait", 20_000, () => {
      if (m.accepted === "no") throw new Error(refused || m.refusal);
      return !!app.holds(t.id, m.id);
    });
    await sleep(app.desktop ? patience : Math.min(patience, 1500));
    const held = app.holds(t.id, m.id);
    if (!(await app.takeBack(t.id, m.id, r.chance(0.5))))
      return `${m.mark} was gone already`;
    await said;
    m.accepted = "no";
    m.refusal = "it was taken back";
    w.ledger.count(`taken back from the ${held}`);
    return `took back ${m.mark} of ${t.id.slice(-6)} from the ${held}`;
  } finally {
    for (const l of links) l.heal();
  }
};

const children: Act = async (w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const n = r.int(1, 3);
  const marks = Array.from({ length: n }, () => w.ledger.mark(step));
  const args = {
    ...(n === 1
      ? { prompt: `echo ${marks[0]} done` }
      : { threads: marks.map((m) => ({ prompt: `echo ${m} done` })) }),
    workspace: r.weighted([
      [5, "folder"],
      [4, "worktree"],
      [1, "fresh"],
    ]),
    under_me: r.chance(0.5),
    wake: r.pick(["each", "all", "never"]),
  };
  for (const mark of marks)
    w.ledger.children.push({ mark, parent: t.id, step });
  return say(
    w,
    app,
    step,
    t.id,
    "tool",
    busy(t),
    0,
    `mcp threads_start ${JSON.stringify(args)}`,
  );
};

const relay: Act = async (w, r, app, step) => {
  const [from, to] = [some(app, r), some(app, r)];
  if (!from || !to || from.id === to.id) return "no two threads";
  const mark = w.ledger.mark(step);
  return say(
    w,
    app,
    step,
    from.id,
    "tool",
    busy(from),
    0,
    `mcp threads_send ${JSON.stringify({ thread: to.id, message: `echo ${mark} done`, queue: r.chance(0.5) })}`,
  );
};

const remind: Act = async (w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const mark = w.ledger.mark(step);
  w.ledger.reminders.push({ mark, thread: t.id, step });
  const said = await say(
    w,
    app,
    step,
    t.id,
    "tool",
    busy(t),
    0,
    `mcp reminders_set ${JSON.stringify({ in_minutes: r.int(18, 60) / 60, message: mark })}`,
  );
  if (r.chance(0.6)) {
    await sleep(r.int(1000, 6000));
    const p = w.projects.find((x) => x.id === t.project);
    if (p && p.name !== "laptop") await sleepProject(w, p.id);
  }
  return said;
};

async function sleepProject(w: World, project: string) {
  await w.watch
    .call({ op: "sleep_project", project })
    .catch((e) => w.note(`sleep: ${why(e)}`));
}

const nap: Act = async (w, r) => {
  const p = r.pick(w.projects.slice(0, 2))!;
  await sleepProject(w, p.id);
  return `${p.name} was put to sleep`;
};

const sleepOnMessage: Act = async (w, r, app, step) => {
  const p = r.pick(w.projects.slice(0, 2))!;
  const t = some(app, r, (x) => open(x) && x.project === p.id);
  if (!t) return "no thread there";
  const slept = sleepProject(w, p.id);
  await sleep(r.pick([0, 0, 5, 50, 300]) ?? 0);
  const said = await say(w, app, step, t.id, "echo", busy(t));
  await slept;
  return `${said} while ${p.name} went to sleep`;
};

const wake: Act = async (w, r, app) => {
  const p = r.pick(w.projects.slice(0, 2))!;
  await app.call({ op: "wake_project", project: p.id });
  return `woke ${p.name}`;
};

const scrap: Act = async (w, r, app) => {
  const p = r.pick(w.projects.slice(0, 2))!;
  w.disturbed.push({ what: "machine deleted", at: Date.now() });
  await app.call({ op: "reset_machine", project: p.id, anyway: true });
  return `deleted ${p.name}'s machine`;
};

const look: Act = async (w, r, app, step) => {
  const t = some(app, r);
  const mark = r.pick(w.ledger.messages)?.mark ?? step;
  const choice = r.int(0, 8);
  if (choice === 0) await app.call({ op: "search", query: mark.slice(0, 40) });
  if (choice === 1)
    await app.call({ op: "usage_stats", range: "7d", filter: {} } as never);
  if (choice === 2) await app.call({ op: "db_stats" });
  if (!t) return "no thread";
  const thread = t.id;
  if (choice === 3) await app.call({ op: "find", thread, query: "done" });
  if (choice === 4) await app.call({ op: "list_dir", thread, path: "." });
  if (choice === 5) await app.call({ op: "changes", thread });
  if (choice === 6)
    await app.call({ op: "mark_seen", thread, seq: t.last_seq });
  if (choice === 7) await app.call({ op: "mark_unread", thread });
  if (choice === 8 && t.machine)
    await app.call({ op: "look_for_threads", machine: t.machine });
  return `looked, ${choice}`;
};

const tune: Act = async (w, r, app, step) => {
  const choice = r.int(0, 6);
  const t = some(app, r);
  if (choice <= 1 && t) {
    const settings = r.pick([
      { model: "haiku" },
      { model: "opus" },
      { effort: "low" },
      { effort: "high" },
      { permission_mode: "acceptEdits" },
      { permission_mode: "default" },
    ])!;
    await app.call({ op: "update_thread", thread: t.id, settings });
    return `${JSON.stringify(settings)} on ${t.id.slice(-6)}`;
  }
  if (choice === 2) {
    const p = r.pick(w.projects)!;
    await app.call({
      op: "update_project",
      project: p.id,
      rules: `rule ${step}`,
    });
    return `new rules in ${p.name}`;
  }
  if (choice === 3) {
    await app.call({
      op: "set_settings",
      settings: { agent_rules: `shared rule ${step}` },
    });
    return "new shared rules";
  }
  if (choice === 4) {
    const label = `VALUE_${r.int(1, 3)}`;
    const known = await app.call({ op: "list_env" });
    const key = known.find((e) => e.label === label)?.key;
    await app.call({
      op: "set_env",
      ...(key ? { key } : {}),
      label,
      var: label,
      value: step,
    });
    return `set ${label}`;
  }
  if (choice === 5) {
    await app.call({
      op: "set_skill",
      name: `skill-${r.int(1, 2)}`,
      files: [
        {
          path: "SKILL.md",
          data: Buffer.from(
            `---\nname: s\ndescription: d\n---\n${step}\n`,
          ).toString("base64"),
          executable: false,
        },
      ],
    } as never);
    return "set a skill";
  }
  await app.call({
    op: "set_settings",
    settings: { max_temporary_machines_total: r.int(2, 6) },
  });
  return "new limits";
};

const visit: Act = async (_w, r, app) => {
  const leaving = r.pick([...app.opened]);
  if (leaving && (app.opened.size > 6 || r.chance(0.3))) {
    app.leave(leaving);
    return `left ${leaving.slice(-6)}`;
  }
  const t = some(app, r, () => true);
  if (!t) return "no thread";
  app.open(t.id);
  return `opened ${t.id.slice(-6)}`;
};

const terminal: Act = async (_w, r, app) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const { term } = await app.call({
    op: "term_open",
    thread: t.id,
    cols: 80,
    rows: 24,
  });
  const data = Buffer.from("echo hi; seq 1 400\n").toString("base64");
  await app.call({ op: "term_input", thread: t.id, term, data });
  if (r.chance(0.6)) await app.call({ op: "term_close", thread: t.id, term });
  return `used a terminal in ${t.id.slice(-6)}`;
};

export const ACTIONS: readonly (readonly [number, readonly [string, Act]])[] = [
  [9, ["new thread", create(false)]],
  [1.5, ["new thread on a fresh machine", create(true)]],
  [12, ["send", saying("echo")]],
  [4, ["send long", saying("echo", (r) => r.int(200, 1500))]],
  [6, ["send steps", saying("steps")]],
  [2, ["ask a question", saying("question")]],
  [2, ["ask approval", saying("approve")]],
  [1.5, ["background command", saying("wait")]],
  [1.5, ["background agent", saying("agent")]],
  [3, ["send files", attach]],
  [5, ["burst", burst]],
  [5, ["stop", stop]],
  [3, ["settle", settle]],
  [2, ["reopen", reopen]],
  [2.5, ["delete", erase]],
  [2, ["rename", rename]],
  [2, ["fork", fork]],
  [2, ["rewind", rewind]],
  [6, ["answer", answer]],
  [3, ["unqueue", unqueue]],
  [3, ["take back without the hub", takeBack]],
  [3, ["start threads", children]],
  [1.5, ["thread to thread", relay]],
  [2.5, ["reminder", remind]],
  [2.5, ["sleep", nap]],
  [3, ["sleep as a message arrives", sleepOnMessage]],
  [1.5, ["wake", wake]],
  [0.3, ["delete machine", scrap]],
  [5, ["look", look]],
  [3, ["tune", tune]],
  [6, ["visit", visit]],
  [1.5, ["terminal", terminal]],
];
