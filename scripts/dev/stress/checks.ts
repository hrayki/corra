import fs from "node:fs";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import type { Event } from "../../../web/src/proto/Event.ts";
import type { HubToApp } from "../../../web/src/proto/HubToApp.ts";
import type { InputPart } from "../../../web/src/proto/InputPart.ts";
import type { Thread } from "../../../web/src/proto/Thread.ts";
import type { State } from "../../../web/src/lib/model.ts";
import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import { openDatabase } from "../database.ts";
import { answerAll, openRequests } from "./actions.ts";
import type { App } from "./app.ts";
import { strange } from "./logs.ts";
import type { Message } from "./ledger.ts";
import { commandOf, measure, sleep, type Measure, why } from "./processes.ts";
import { until, type World } from "./world.ts";

type Row = Record<string, any>;

const all = (db: DatabaseSync, sql: string, ...args: any[]) =>
  db.prepare(sql).all(...args) as Row[];

const short = (id: string) => id.slice(-6);

function eventsOf(db: DatabaseSync, thread: string): StoredEvent[] {
  return all(
    db,
    "SELECT seq, ts, data FROM events WHERE thread = ? ORDER BY seq",
    thread,
  ).map((r) => ({ seq: r.seq, ts: r.ts, ...(JSON.parse(r.data) as Event) }));
}

function unrest(w: World): string[] {
  const out: string[] = [];
  if (!w.hub.up) return ["the hub is down"];
  const now = Date.now();
  w.db((db) => {
    for (const t of all(
      db,
      "SELECT id, status, machine FROM threads WHERE status IN ('starting', 'running', 'waiting')",
    ))
      out.push(
        `thread ${short(t.id)} is ${t.status} on ${short(t.machine ?? "nothing")}`,
      );
    for (const d of all(db, "SELECT id, thread FROM deliveries"))
      out.push(`message ${short(d.id)} is on its way to ${short(d.thread)}`);
    for (const q of all(
      db,
      "SELECT q.id, q.thread, t.status FROM queue q JOIN threads t ON t.id = q.thread",
    ))
      out.push(
        `message ${short(q.id)} waits in the queue of ${short(q.thread)}, ${q.status}`,
      );
    for (const r of all(db, "SELECT id, thread, at FROM reminders"))
      out.push(
        `reminder ${short(r.id)} of ${short(r.thread)} is due in ${r.at - now} ms`,
      );
    for (const m of all(db, "SELECT name, status, sleep_ref FROM machines")) {
      const moving =
        ["creating", "offline", "destroying"].includes(m.status) ||
        (m.status === "failed" && !!m.sleep_ref);
      if (moving) out.push(`machine ${m.name} is ${m.status}`);
    }
  });
  w.db((db) => {
    for (const m of all(
      db,
      `SELECT m.name FROM machines m LEFT JOIN threads t ON t.id = m.fresh_for
       WHERE m.fresh_for IS NOT NULL AND m.status NOT IN ('destroyed', 'failed')
         AND (t.id IS NULL OR t.settled_at IS NOT NULL OR t.hidden_at IS NOT NULL)`,
    ))
      out.push(`fresh machine ${m.name} outlives its thread`);
  });
  for (const b of w.cloud.live()) {
    if (b.status === "booting" || b.status === "stopping")
      out.push(`sandbox ${b.name} is ${b.status}`);
  }
  for (const place of [...w.cloud.live(), w.computer])
    if (place.link.halfCut)
      out.push(`${place.name}'s connection is cut on one side`);
  for (const [t, n] of Object.entries(w.watch.state.working))
    out.push(
      `thread ${short(t)} has ${n.agents} agents, ${n.commands} commands`,
    );
  for (const m of Object.values(w.watch.state.machines))
    if (m.sleeping) out.push(`machine ${m.name} is going to sleep`);
  return out;
}

async function nudge(w: World, nudged: Map<string, number>) {
  if (!w.watch.atHub) {
    if (w.watch.gaveUp) await w.watch.boot();
    return;
  }
  const [waiting, stuck] = w.db((db) => [
    all(db, "SELECT id FROM threads WHERE status = 'waiting'").map((t) => ({
      id: t.id as string,
      events: eventsOf(db, t.id),
    })),
    all(
      db,
      "SELECT q.thread, min(q.seq) AS seq, q.id FROM queue q JOIN threads t ON t.id = q.thread WHERE t.status IN ('error', 'idle') AND q.waits_for IS NULL AND q.thread NOT IN (SELECT thread FROM deliveries) GROUP BY q.thread",
    ),
  ]);
  const once = async (key: string, act: () => Promise<unknown>) => {
    if (Date.now() - (nudged.get(key) ?? 0) < 5000) return;
    nudged.set(key, Date.now());
    await act().catch((e) => w.note(`nudge ${key}: ${why(e)}`));
  };
  for (const t of waiting)
    for (const id of openRequests(t.events).keys())
      await once(`answer ${id}`, () =>
        answerAll(w.watch, t.id, t.events, true),
      );
  for (const q of stuck) {
    const failed = w.db((db) => {
      const last = db
        .prepare(
          "SELECT data FROM events WHERE thread = ? AND kind = 'turn_completed' ORDER BY seq DESC LIMIT 1",
        )
        .get(q.thread) as Row | undefined;
      const status = db
        .prepare("SELECT status FROM threads WHERE id = ?")
        .get(q.thread) as Row | undefined;
      return (
        status?.status === "error" ||
        (last && JSON.parse(last.data).outcome === "failed")
      );
    });
    if (!failed) {
      const key = `idle ${q.thread} ${q.id}`;
      const since = nudged.get(key) ?? Date.now();
      nudged.set(key, since);
      if (Date.now() - since > 25_000)
        w.fail(
          "a queue",
          `message ${q.id} waited over 25 s behind nothing in ${q.thread}`,
        );
      continue;
    }
    const m = w.ledger.messages.find((x) => x.id === q.id);
    if (m) m.moved = true;
    await once(`queue ${q.thread}`, () =>
      w.watch.call({ op: "unqueue", thread: q.thread, item: q.id, send: true }),
    );
  }
}

export async function calm(w: World, calls: () => string[]): Promise<boolean> {
  const began = Date.now();
  const nudged = new Map<string, number>();
  let quietSince = 0;
  let mark = "";
  let told = began;
  for (;;) {
    let left: string[];
    try {
      left = [...unrest(w), ...calls().map((c) => `${c} is unanswered`)];
      if (!left.length) {
        const now = w.db((db) =>
          JSON.stringify([
            all(db, "SELECT max(n) AS n FROM changes"),
            all(db, "SELECT count(*) AS n, max(ts) AS t FROM events"),
          ]),
        );
        if (now !== mark) {
          mark = now;
          quietSince = Date.now();
        }
        if (Date.now() - quietSince > 2500) {
          w.note(`calm after ${Date.now() - began} ms`);
          return true;
        }
      } else mark = "";
      await nudge(w, nudged);
    } catch (e) {
      left = [`can't tell: ${why(e)}`];
      mark = "";
    }
    if (Date.now() - told > 30_000) {
      told = Date.now();
      w.note(`not calm yet: ${left.slice(0, 12).join("; ")}`);
    }
    if (Date.now() - began > 17 * 60_000) {
      for (const l of left) w.fail("it never settles", l);
      return false;
    }
    await sleep(200);
  }
}

const inputText = (input: InputPart[]) =>
  input.flatMap((p) => (p.type === "text" ? [p.text] : [])).join("\n");

type Turn = {
  id: string;
  at: number;
  text: string;
  cause?: string;
  said: string[];
  folded: { id: string; text: string; seq: number }[];
  unread: Set<string>;
  tools: number;
  outcome?: string;
  endedByHub: boolean;
  error?: string;
  startedAt: number;
  endedAt: number;
};

function turnsOf(
  w: World,
  thread: string,
  events: StoredEvent[],
  hubs: Set<number>,
): Turn[] {
  const turns: Turn[] = [];
  const by = new Map<string, Turn>();
  const bad = (what: string) =>
    w.fail("a thread's events", `${thread}: ${what}`);
  events.forEach((e, i) => {
    if (i && e.seq !== events[i - 1].seq + 1)
      bad(`event ${e.seq} follows ${events[i - 1].seq}`);
    if (e.kind === "turn_started") {
      if (by.has(e.turn)) bad(`turn ${e.turn} starts twice`);
      const open = turns.at(-1);
      if (open && !open.outcome)
        bad(`turn ${e.turn} starts while ${open.id} is open`);
      const t: Turn = {
        id: e.turn,
        at: e.seq,
        text: inputText(e.input),
        cause: e.cause,
        said: [],
        folded: [],
        unread: new Set(),
        tools: 0,
        endedByHub: false,
        startedAt: e.ts,
        endedAt: 0,
      };
      by.set(e.turn, t);
      turns.push(t);
    }
    if (e.kind === "item_completed") {
      const t = by.get(e.turn);
      if (!t) return bad(`item ${e.item.id} belongs to no turn`);
      if (e.item.parent) return;
      if (e.item.type === "agent_message") t.said.push(e.item.text);
      if (e.item.type === "tool_call") t.tools++;
      if (e.item.type === "user_message")
        t.folded.push({
          id: e.item.id,
          text: inputText(e.item.content),
          seq: e.seq,
        });
    }
    if (e.kind === "unread") for (const t of turns) t.unread.add(e.item);
    if (e.kind === "turn_completed") {
      const t = by.get(e.turn);
      if (!t) return bad(`turn ${e.turn} ends without a start`);
      if (t.outcome && !t.endedByHub)
        return bad(`turn ${e.turn} ends twice, at ${e.seq}`);
      t.endedByHub = hubs.has(e.seq);
      t.outcome = e.outcome;
      t.error = e.error;
      t.endedAt = e.ts;
    }
  });
  const last = turns.at(-1);
  if (last && !last.outcome) bad(`turn ${last.id} never ends`);
  return turns;
}

type Place = { turn: Turn; own: boolean; seq: number; unread: boolean };

function firstShown(m: Message, turns: Turn[]): number {
  const folded = turns.flatMap((t) =>
    t.folded.filter((f) => f.text === m.text && !t.unread.has(f.id)),
  );
  const own = turns.filter((t) => t.text === m.text);
  return Math.min(...folded.map((f) => f.seq), ...own.map((t) => t.at));
}

function placesOf(m: Message, turns: Turn[]): Place[] {
  const out: Place[] = [];
  const started = new Set(turns.map((t) => `${t.id}:input`));
  for (const turn of turns) {
    const own = `${turn.id}:input`;
    if (turn.text === m.text)
      out.push({ turn, own: true, seq: turn.at, unread: turn.unread.has(own) });
    for (const f of turn.folded)
      if (f.text === m.text && !started.has(f.id))
        out.push({
          turn,
          own: false,
          seq: f.seq,
          unread: turn.unread.has(f.id),
        });
  }
  return out;
}

function answered(m: Message, t: Turn): string | null {
  if (m.kind === "echo") {
    const want = m.text.slice("echo ".length);
    if (!t.said.some((x) => x === want || x.startsWith(`${want}\nAttached`)))
      return `the answer isn't what was asked for: ${JSON.stringify(t.said).slice(0, 200)}`;
  }
  if (m.kind === "steps") {
    if (!t.said.some((s) => s.endsWith("Nothing needed changing.")))
      return "its last message is missing";
    if (t.tools !== 8) return `it shows ${t.tools} of 8 steps`;
  }
  if (!t.said.length) return "nothing was said";
  return null;
}

function checkMessages(w: World, db: DatabaseSync) {
  const threads = new Set(all(db, "SELECT id FROM threads").map((t) => t.id));
  for (const a of [...w.apps, w.watch]) w.ledger.returned.push(...a.given());
  const held = new Set(all(db, "SELECT id FROM given_back").map((m) => m.id));
  const byThread = new Map<string, Message[]>();
  for (const m of w.ledger.messages) {
    if (!byThread.has(m.thread)) byThread.set(m.thread, []);
    byThread.get(m.thread)!.push(m);
  }
  for (const id of threads) {
    const events = eventsOf(db, id);
    const hubs = new Set(
      all(
        db,
        "SELECT seq FROM events WHERE thread = ? AND runner_seq IS NULL",
        id,
      ).map((e) => e.seq as number),
    );
    const turns = turnsOf(w, id, events, hubs);
    const failures = events.filter(
      (e) =>
        e.kind === "notice" &&
        e.level === "error" &&
        e.text.startsWith("Couldn't send"),
    ).length;
    let untold = failures;
    const sent = byThread.get(id) ?? [];
    const placed: { m: Message; seq: number }[] = [];
    for (const m of sent) {
      const tell = (what: string) =>
        w.fail(
          "a message",
          `step ${m.step}, ${m.kind} ${m.mark.slice(0, 60)} (${m.id}) to ${id}: ${what}`,
        );
      const places = placesOf(m, turns);
      const kept = places.filter((p) => !p.unread);
      if (kept.length > 1 || places.length > 2)
        tell(`it is there ${places.length} times`);
      if (m.accepted === "no" && places.length)
        tell(`the hub refused it (${m.refusal}) and ran it`);
      if (!places.length && m.accepted === "yes") {
        if (w.ledger.wasReturned(m) || held.has(m.id)) continue;
        if (w.ledger.excused(m)) continue;
        if (untold > 0) {
          untold--;
          w.ledger.count("told it couldn't be sent");
          continue;
        }
        tell("the hub took it and it is gone");
      }
      const p = kept[0];
      if (!p) continue;
      placed.push({ m, seq: firstShown(m, turns) });
      if (p.own && p.turn.outcome === "completed") {
        const wrong = answered(m, p.turn);
        if (wrong) tell(wrong);
      }
      w.ledger.count(`turn ${p.turn.outcome}`);
    }
    for (const a of placed)
      for (const b of placed)
        if (
          a.m.app === b.m.app &&
          (b.m.queue || !a.m.queue) &&
          (a.m.queued === b.m.queued || !b.m.queue) &&
          !a.m.moved &&
          !b.m.moved &&
          (a.m.answeredAt ?? Infinity) < b.m.sentAt &&
          a.seq > b.seq
        )
          w.fail(
            "the order",
            `${id}: ${a.m.mark} (step ${a.m.step}) was sent before ${b.m.mark} (step ${b.m.step}) and runs after it`,
          );
  }
  for (const thread of byThread.keys())
    if (!threads.has(thread) && !w.ledger.deleted.has(thread)) {
      const lost = byThread
        .get(thread)!
        .filter((m) => m.accepted === "yes" && !w.ledger.excused(m));
      if (lost.length)
        w.fail("a thread", `${thread} is gone and nobody deleted it`);
    }
}

function checkTools(w: World, db: DatabaseSync) {
  const threads = all(db, "SELECT id, started_by FROM threads");
  const texts = new Map<string, { thread: string; turn: string }[]>();
  for (const e of all(
    db,
    "SELECT thread, data FROM events WHERE kind = 'turn_started'",
  )) {
    const v = JSON.parse(e.data);
    const text = inputText(v.input);
    for (const [mark] of text.matchAll(/z[\dx]+n\d+z/g)) {
      if (!texts.has(mark)) texts.set(mark, []);
      const at = { thread: e.thread, turn: v.turn };
      if (
        text.startsWith(`echo ${mark}`) ||
        text === `[corra] Reminder: ${mark}`
      )
        texts.get(mark)!.push(at);
    }
  }
  for (const c of w.ledger.children) {
    const ran = new Set((texts.get(c.mark) ?? []).map((x) => x.turn));
    if (ran.size > 1)
      w.fail(
        "a started thread",
        `step ${c.step}: ${c.mark} ran ${ran.size} times`,
      );
  }
  for (const r of w.ledger.reminders) {
    const ran = (texts.get(r.mark) ?? []).filter((x) => x.thread === r.thread);
    if (ran.length > 1)
      w.fail(
        "a reminder",
        `step ${r.step}: ${r.mark} fired ${ran.length} times`,
      );
    if (ran.length || !threads.some((t) => t.id === r.thread)) continue;
    const excuse = w.ledger.reasons.some((x) => x.thread === r.thread);
    const events = eventsOf(db, r.thread);
    const set = events.some(
      (e) =>
        e.kind === "item_completed" &&
        e.item.type === "tool_call" &&
        e.item.status === "completed" &&
        JSON.stringify(e.item.input).includes(r.mark) &&
        /reminders/.test(e.item.name),
    );
    const folded = events.some(
      (e) =>
        e.kind === "item_completed" &&
        e.item.type === "user_message" &&
        inputText(e.item.content) === `[corra] Reminder: ${r.mark}`,
    );
    const told = events.some(
      (e) => e.kind === "notice" && e.text.startsWith("Couldn't send"),
    );
    if (set && !folded && !excuse && !told)
      w.fail(
        "a reminder",
        `step ${r.step}: ${r.mark} was set in ${r.thread} and never came`,
      );
  }
}

function checkWaits(w: World, db: DatabaseSync) {
  for (const b of all(
    db,
    "SELECT waiter, batch, count(*) AS n, count(outcome) AS ended, group_concat(thread) AS threads FROM waits GROUP BY batch",
  )) {
    if (b.ended < b.n) {
      w.fail(
        "a wait",
        `${b.waiter} still waits on ${b.n - b.ended} of ${b.threads}, and all is quiet`,
      );
      continue;
    }
    const heard = all(
      db,
      "SELECT data FROM events WHERE thread = ? AND kind IN ('turn_started', 'item_completed') AND data LIKE '%[corra]%'",
      b.waiter,
    ).map((e) => e.data as string);
    const told = all(
      db,
      "SELECT 1 FROM events WHERE thread = ? AND kind = 'notice' AND data LIKE '%Couldn''t send%'",
      b.waiter,
    ).length;
    const ids = String(b.threads).split(",");
    const missing = ids.filter((id) => !heard.some((h) => h.includes(id)));
    const excused = w.ledger.reasons.some((x) => x.thread === b.waiter);
    if (missing.length && !excused && !told)
      w.fail(
        "a wait",
        `${b.waiter} never heard that ${missing.join(", ")} ended`,
      );
  }
}

function checkUsage(w: World, db: DatabaseSync) {
  const rows = new Map<string, Row[]>();
  for (const u of all(db, "SELECT * FROM usage_turns WHERE turns > 0")) {
    if (!rows.has(u.turn)) rows.set(u.turn, []);
    rows.get(u.turn)!.push(u);
  }
  for (const [turn, list] of rows)
    if (new Set(list.map((u) => u.ts)).size > 1)
      w.fail("usage", `turn ${turn} is counted ${list.length} times`);
  for (const e of all(
    db,
    "SELECT thread, data FROM events WHERE kind = 'turn_completed'",
  )) {
    const v = JSON.parse(e.data);
    if (!v.usage) continue;
    const used = rows.get(v.turn);
    if (!used) {
      w.fail("usage", `turn ${v.turn} of ${e.thread} isn't counted`);
      continue;
    }
    const out = used.reduce((n, u) => n + u.output_tokens, 0);
    if (out !== v.usage.output_tokens)
      w.fail(
        "usage",
        `turn ${v.turn} used ${v.usage.output_tokens} and ${out} are counted`,
      );
  }
}

function checkDatabase(w: World, db: DatabaseSync) {
  const integrity = all(db, "PRAGMA integrity_check");
  if (integrity[0]?.integrity_check !== "ok")
    w.fail("the database", JSON.stringify(integrity).slice(0, 500));
  const keys = all(db, "PRAGMA foreign_key_check");
  if (keys.length)
    w.fail(
      "the database",
      `foreign keys: ${JSON.stringify(keys).slice(0, 500)}`,
    );
  for (const t of all(
    db,
    "SELECT id FROM threads t WHERE session_id IS NULL AND EXISTS (SELECT 1 FROM events e WHERE e.thread = t.id AND e.kind = 'session' AND e.runner_seq IS NOT NULL)",
  ))
    if (!w.ledger.reasons.some((r) => r.thread === t.id && r.why === "rewound"))
      w.fail("a thread's row", `${t.id} has a session and doesn't know it`);
  for (const t of all(
    db,
    "SELECT t.id, t.last_seq, t.status, (SELECT max(seq) FROM events e WHERE e.thread = t.id) AS top FROM threads t",
  ))
    if ((t.top ?? 0) !== t.last_seq)
      w.fail(
        "a thread's row",
        `${t.id} says its last event is ${t.last_seq}, and it is ${t.top}`,
      );
}

function checkMachines(w: World, db: DatabaseSync) {
  const known = new Set<string>();
  for (const m of all(
    db,
    "SELECT * FROM machines WHERE provider = 'daytona'",
  )) {
    for (const ref of [m.provider_ref, m.sleep_ref]) if (ref) known.add(ref);
    const box = w.cloud.boxes.get(m.provider_ref ?? m.sleep_ref ?? "");
    const real = box?.status ?? "nothing";
    const running = box ? box.processes() : [];
    const bad = (what: string) =>
      w.fail("a machine", `${m.name} is ${m.status}: ${what}`);
    if (m.status === "connected") {
      if (real !== "running") bad(`its sandbox is ${real}`);
      if (box && !w.cloud.runners(box).length) bad("it has no runner");
    }
    if (m.status === "asleep") {
      if (!["stopped", "lost"].includes(real)) bad(`its sandbox is ${real}`);
      if (running.length && !(box && w.cloud.frozen(box)))
        bad(`it runs ${running.map((p) => commandOf(p)).join("; ")}`);
    }
    if (
      m.status === "destroyed" &&
      !["deleted", "lost", "nothing"].includes(real)
    )
      bad(`its sandbox is ${real}`);
  }
  const cleaned = Date.now() - w.hub.upSince > 45_000;
  for (const b of w.cloud.live())
    if (!known.has(b.id) && cleaned && Date.now() - b.made > 21 * 60_000)
      w.fail(
        "a machine",
        `the hub has forgotten ${b.name}, made ${Date.now() - b.made} ms ago`,
      );
  const c = db
    .prepare("SELECT status FROM machines WHERE id = ?")
    .get(w.computer.machine) as Row | undefined;
  if (c?.status !== "connected")
    w.fail("a machine", `the computer is on and shows as ${c?.status}`);
}

function checkAgents(w: World, db: DatabaseSync) {
  const places = [
    { name: "the computer", machine: w.computer.machine, all: w.computer },
    ...w.cloud
      .live()
      .filter((b) => b.status === "running")
      .map((b) => ({ name: b.name, machine: b.machine, all: b })),
  ];
  for (const { name, machine, all: at } of places) {
    const known = new Map(
      all(
        db,
        "SELECT id, session_id FROM threads WHERE machine = ? AND session_id IS NOT NULL",
        machine,
      ).map((t) => [t.session_id as string, t.id as string]),
    );
    const seen = new Set<string>();
    for (const pid of at.processes()) {
      const args = commandOf(pid, 2000).split(" ");
      if (!args.some((a) => a.endsWith("fake-claude.ts"))) continue;
      if (args.includes("--fork-session")) continue;
      const flag = args.findIndex((a) =>
        ["--session-id", "--resume"].includes(a),
      );
      if (flag < 0) continue;
      const session = args[flag + 1];
      if (seen.has(session))
        w.fail("an agent", `two of them run session ${session} on ${name}`);
      seen.add(session);
      if (!known.has(session))
        w.fail(
          "an agent",
          `one runs session ${session} on ${name}, and no thread there has it`,
        );
    }
  }
}

type Snapshot = Extract<HubToApp, { t: "snapshot" }>;

async function freshSnapshot(w: World): Promise<Snapshot> {
  const ws = new WebSocket(`${w.hub.url.replace("http", "ws")}/app`);
  try {
    return await new Promise<Snapshot>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("no snapshot")), 20_000);
      ws.onmessage = (ev) => {
        const m: HubToApp = JSON.parse(String(ev.data));
        if (m.t !== "snapshot") return;
        clearTimeout(timer);
        resolve(m);
      };
      ws.onerror = () => {
        clearTimeout(timer);
        reject(new Error("a fresh app couldn't connect"));
      };
    });
  } finally {
    ws.close();
  }
}

const plain = (v: unknown): string =>
  JSON.stringify(v, (_k, x) =>
    x && typeof x === "object" && !Array.isArray(x)
      ? Object.fromEntries(
          Object.entries(x)
            .filter(([, y]) => y !== undefined && y !== null)
            .sort(([a], [b]) => (a < b ? -1 : 1)),
        )
      : x,
  );

function differences(
  what: string,
  mine: Record<string, any>,
  theirs: Record<string, any>,
  ignore: string[],
): string[] {
  const out: string[] = [];
  for (const id of new Set([...Object.keys(mine), ...Object.keys(theirs)])) {
    const [a, b] = [mine[id], theirs[id]];
    if (!a || !b) {
      out.push(`${what} ${id} is ${a ? "only here" : "missing here"}`);
      continue;
    }
    for (const key of new Set([...Object.keys(a), ...Object.keys(b)]))
      if (
        !ignore.includes(key) &&
        plain(a[key] ?? null) !== plain(b[key] ?? null)
      )
        out.push(
          `${what} ${id} has ${key} ${plain(a[key])?.slice(0, 120)}, and it is ${plain(b[key])?.slice(0, 120)}`,
        );
  }
  return out;
}

const index = <T extends { id: string }>(list: T[]) =>
  Object.fromEntries(list.map((x) => [x.id, x]));

const LIVE = ["last_seen", "disk_used_mb", "info"];

function slim(e: StoredEvent): string {
  if (e.kind === "item_started" || e.kind === "item_completed")
    return `${e.kind} ${e.turn} ${e.item.id} ${e.item.type === "agent_message" ? e.item.text : ""}`;
  return e.kind === "session" ? e.kind : plain(e);
}

const MOVES = [
  "turn_started",
  "turn_completed",
  "request",
  "request_resolved",
  "session",
  "settings_changed",
];

function caughtUp(w: World, mine: State["threads"], real: Thread[]) {
  const said = { ...mine };
  w.db((db) => {
    for (const t of real) {
      const m = mine[t.id];
      if (!m || m.last_seq >= t.last_seq) continue;
      const later = all(
        db,
        "SELECT kind FROM events WHERE thread = ? AND seq > ?",
        t.id,
        m.last_seq,
      );
      if (!later.some((e) => MOVES.includes(e.kind)))
        said[t.id] = { ...m, last_seq: t.last_seq, updated_at: t.updated_at };
    }
  });
  return said;
}

function appDiffers(
  w: World,
  app: App,
  snap: Snapshot,
  events: Map<string, StoredEvent[]>,
  queues: Set<string>,
): string[] {
  const s = app.state;
  const linked = s.connection === "runner-linked";
  const shown = new Set(snap.machines.map((m) => m.id));
  const kept = index(
    Object.values(s.machines).filter(
      (m) => m.status !== "destroyed" || shown.has(m.id),
    ),
  );
  const out = [
    ...differences(
      "thread",
      caughtUp(w, s.threads, snap.threads),
      index(snap.threads),
      [],
    ),
    ...differences("machine", kept, index(snap.machines), LIVE),
    ...differences("project", s.projects, index(snap.projects), []),
  ];
  if (plain(s.settings) !== plain(snap.settings))
    out.push("the settings differ");
  for (const thread of app.opened) {
    const real = events.get(thread);
    if (!real) continue;
    const mine = app.eventsOf(thread);
    if (s.loading[thread]) out.push(`${thread} is still loading`);
    const by = new Map(real.map((e) => [e.seq, e]));
    const last = mine.at(-1)?.seq ?? 0;
    if (last !== (real.at(-1)?.seq ?? 0))
      out.push(
        `${thread} shows events up to ${last}, and there are ${real.at(-1)?.seq ?? 0}`,
      );
    for (const e of mine) {
      const r = by.get(e.seq);
      if (!r) out.push(`${thread} shows event ${e.seq}, which isn't there`);
      else if (slim(r) !== slim(e) && e.kind !== "item_started")
        out.push(
          `${thread} shows ${slim(e).slice(0, 150)} at ${e.seq}, and it is ${slim(r).slice(0, 150)}`,
        );
    }
    const turns = real.filter((e) => e.kind === "turn_completed").slice(-3);
    for (const t of turns)
      if (!mine.some((e) => e.seq === t.seq))
        out.push(
          `${thread} lacks event ${t.seq}, the end of a recent turn; it shows ${mine.map((e) => e.seq).join(" ")}, with earlier ones from ${s.earlier[thread]}`,
        );
    if ((s.queues[thread]?.length ?? 0) > 0 && !queues.has(thread))
      out.push(`${thread} shows a queue that is empty`);
    if (s.pending[thread]?.length && !linked)
      out.push(
        `${thread} still shows ${s.pending[thread].length} messages as being sent: ${plain(s.pending[thread]).slice(0, 200)}`,
      );
  }
  return out;
}

async function checkApps(w: World) {
  const apps = [w.watch, ...w.apps];
  for (const app of apps) if (app.gaveUp) await app.boot();
  const began = Date.now();
  for (;;) {
    const late = apps.filter((a) => !a.atHub);
    let found: string[] = late.map((a) => `${a.name} isn't connected`);
    if (!late.length) {
      const snap = await freshSnapshot(w);
      const [events, queues] = w.db((db) => {
        const wanted = new Set(apps.flatMap((a) => [...a.opened]));
        const there = new Set(
          all(db, "SELECT id FROM threads").map((t) => t.id),
        );
        return [
          new Map(
            [...wanted]
              .filter((t) => there.has(t))
              .map((t) => [t, eventsOf(db, t)] as const),
          ),
          new Set(
            all(db, "SELECT DISTINCT thread FROM queue").map((q) => q.thread),
          ),
        ] as const;
      });
      found = apps.flatMap((a) =>
        appDiffers(w, a, snap, events, queues).map((d) => `${a.name}: ${d}`),
      );
      const rows = w.db((db) =>
        index(
          all(db, "SELECT id, status, title, last_seq FROM threads") as {
            id: string;
          }[],
        ),
      );
      found.push(
        ...differences(
          "a fresh app's thread",
          index(
            snap.threads.map(({ id, status, title, last_seq }) => ({
              id,
              status,
              title,
              last_seq,
            })),
          ),
          rows,
          [],
        ),
      );
    }
    if (!found.length) return;
    if (Date.now() - began > 60_000) {
      for (const f of found.slice(0, 20)) w.fail("what an app shows", f);
      return;
    }
    await sleep(250);
  }
}

async function checkCopy(w: World) {
  const dir = path.join(w.computer.home, ".local/share/corra");
  const files = fs
    .readdirSync(dir, { recursive: true })
    .map(String)
    .filter((f) => f.endsWith(".db"));
  const me = w.computer.machine;
  const began = Date.now();
  for (;;) {
    const found: string[] = [];
    for (const f of files) {
      const copy = openDatabase(path.join(dir, f), {
        readOnly: true,
        timeout: 5000,
      });
      try {
        const ok = all(copy, "PRAGMA integrity_check");
        if (ok[0]?.integrity_check !== "ok")
          w.fail("the runner's copy", JSON.stringify(ok).slice(0, 300));
        w.db((db) => {
          const columns =
            "id, project, title, machine, session_id, cwd, settings, status, last_seq, pinned_at, settled_at, hidden_at";
          const real = index(
            all(
              db,
              `SELECT ${columns} FROM threads WHERE machine = ? OR (settled_at IS NULL AND hidden_at IS NULL)`,
              me,
            ) as { id: string }[],
          );
          const mine = index(
            all(copy, `SELECT ${columns} FROM threads`) as { id: string }[],
          );
          found.push(...differences("thread", mine, real, []));
          for (const id of Object.keys(real)) {
            const [a, b] = [eventsOf(copy, id), eventsOf(db, id)];
            const last = [a.at(-1)?.seq ?? 0, b.at(-1)?.seq ?? 0];
            if (last[0] !== last[1])
              found.push(
                `${id} ends at ${last[0]}, and the hub's at ${last[1]}`,
              );
            const by = new Map(b.map((e) => [e.seq, plain(e)]));
            for (const e of a)
              if (by.get(e.seq) !== plain(e)) {
                found.push(`${id} differs from the hub at event ${e.seq}`);
                break;
              }
          }
          for (const [table, what] of [
            ["outbox", "changes"],
            ["queued_sends", "messages"],
          ]) {
            const n = all(copy, `SELECT count(*) AS n FROM ${table}`)[0].n;
            if (n) found.push(`${n} ${what} never reached the hub`);
          }
        });
      } finally {
        copy.close();
      }
    }
    if (!found.length) return;
    if (Date.now() - began > 60_000) {
      for (const f of found.slice(0, 20)) w.fail("the runner's copy", f);
      return;
    }
    await sleep(250);
  }
}

function checkFiles(w: World) {
  const threads = w.db(
    (db) => new Set(all(db, "SELECT id FROM threads").map((t) => t.id)),
  );
  const homes = [
    { name: "the computer", home: w.computer.home },
    ...w.cloud
      .live()
      .filter((b) => b.status === "running")
      .map((b) => ({ name: b.name, home: b.home })),
  ];
  const left: string[] = [];
  for (const { name, home } of homes) {
    const dir = path.join(home, ".corra/uploads");
    for (const id of fs.existsSync(dir) ? fs.readdirSync(dir) : [])
      if (!threads.has(id)) left.push(`${name} keeps uploads of ${id}`);
  }
  if (left.length) w.ledger.count("folders left of deleted threads");
}

type Sample = Measure & { temp: number };

const ENOUGH_MB = 300;

export class Growth {
  private readonly seen = new Map<string, Sample[]>();

  sample(w: World): string {
    const temp = (dir: string) =>
      fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true }).length : 0;
    const of = [
      { name: "hub", pid: w.hub.pid, dir: w.hub.tmp },
      {
        name: "computer",
        pid: w.computer.runners().at(-1),
        dir: path.join(w.computer.home, "tmp"),
      },
    ];
    const said: string[] = [];
    for (const { name, pid, dir } of of) {
      const m = pid ? measure(pid) : null;
      if (!m) continue;
      const key = `${name}/${m.pid}/${m.started}`;
      const list = this.seen.get(key) ?? [];
      list.push({ ...m, temp: temp(dir) });
      this.seen.set(key, list);
      said.push(
        `${name} ${m.rss} MB, ${m.files} files, ${m.tasks} threads, ${temp(dir)} temporary`,
      );
      this.judge(w, name, list);
    }
    return said.join("; ");
  }

  private judge(w: World, name: string, list: Sample[]) {
    if (list.length < 6) return;
    const last = list.slice(-5);
    const grows = (of: (s: Sample) => number, by: number) =>
      last.every((s, i) => !i || of(s) > of(last[i - 1])) &&
      of(last[4]) - of(last[0]) >= by;
    const series = (of: (s: Sample) => number) => list.map(of).join(", ");
    if (grows((s) => s.files, 10))
      w.fail("growth", `${name}'s open files: ${series((s) => s.files)}`);
    if (grows((s) => s.temp, 5))
      w.fail("growth", `${name}'s temporary files: ${series((s) => s.temp)}`);
    if (last[4].rss > ENOUGH_MB && grows((s) => s.rss, 60))
      w.fail("growth", `${name}'s memory in MB: ${series((s) => s.rss)}`);
  }
}

function checkNotes(w: World, db: DatabaseSync) {
  const stuck = db
    .prepare(
      `SELECT id, thread, text, state FROM hub_notes n WHERE state IN ('due', 'sent')
         OR (state = 'read' AND (SELECT json_extract(data, '$.outcome') FROM events
           WHERE thread = n.thread AND kind = 'turn_completed' ORDER BY seq DESC LIMIT 1) = 'completed')`,
    )
    .all();
  const rewound = new Set(
    w.ledger.reasons.filter((x) => x.why === "rewound").map((x) => x.thread),
  );
  for (const n of stuck)
    if (n.state !== "read" || !rewound.has(n.thread as string))
        w.fail(
      "a note",
      `the hub's ${JSON.stringify(n.text)} to ${n.thread} is still ${n.state}`,
    );
}

export async function checkAll(w: World) {
  w.db((db) => {
    checkDatabase(w, db);
    checkMessages(w, db);
    checkTools(w, db);
    checkWaits(w, db);
    checkUsage(w, db);
    checkMachines(w, db);
    checkAgents(w, db);
    checkNotes(w, db);
  });
  await checkApps(w);
  await checkCopy(w);
  checkFiles(w);
  for (const l of strange(w.logs)) w.fail("a log line", l);
}

export async function checkNothingLeft(w: World) {
  const app = w.watch;
  for (const t of app.threads()) {
    await app
      .call({ op: "update_thread", thread: t.id, hidden: true })
      .catch((e) => w.note(`hiding: ${why(e)}`));
    await app
      .call({ op: "delete_thread", thread: t.id })
      .catch((e) => w.note(`deleting: ${why(e)}`));
  }
  for (const p of w.projects.slice(0, 2))
    await app.call({ op: "delete_project", project: p.id });
  await app.call({ op: "remove_machine", machine: w.computer.machine });
  await until("everything to be deleted", 60_000, () => {
    const rows = w.db((db) =>
      [
        "threads",
        "events",
        "queue",
        "deliveries",
        "session_files",
        "reminders",
        "waits",
        "approvals",
        "hub_notes",
        "given_back",
        "untold",
      ].map((t) => all(db, `SELECT count(*) AS n FROM ${t}`)[0].n as number),
    );
    return rows.every((n) => !n);
  }).catch((e) => w.fail("what is left", why(e)));
  const lasting = () => {
    const known = w.db((db) =>
      all(db, "SELECT provider_ref, sleep_ref FROM machines").flatMap((m) => [
        m.provider_ref,
        m.sleep_ref,
      ]),
    );
    return w.cloud
      .live()
      .filter((b) => known.includes(b.id) || Date.now() - b.made > 21 * 60_000);
  };
  await until("the machines to go", 180_000, () => !lasting().length).catch(
    () => {
      for (const b of lasting())
        w.fail("what is left", `sandbox ${b.name} is ${b.status}`);
    },
  );
}
