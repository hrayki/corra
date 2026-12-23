import fs from "node:fs";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import type { AccessAsk } from "../../../web/src/proto/AccessAsk.ts";
import type { InputPart } from "../../../web/src/proto/InputPart.ts";
import type { RequestResponse } from "../../../web/src/proto/RequestResponse.ts";
import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import { ACCESS, busy, say, some, type Act } from "./actions.ts";
import type { App } from "./app.ts";
import { sleep } from "./processes.ts";
import type { World } from "./world.ts";

const HUB_REQUEST = "hub-";

type Card = { request: string; thread: string; ask: AccessAsk };

const cards = (w: World, sql: string, ...args: string[]): Card[] =>
  w.db((db) =>
    db
      .prepare(sql)
      .all(...args)
      .map((r) => ({
        request: r.request as string,
        thread: r.thread as string,
        ask: JSON.parse(r.ask as string),
      })),
  );

const waiting = (w: World) =>
  cards(
    w,
    "SELECT id AS request, thread, input AS ask FROM approvals WHERE action = ?",
    ACCESS,
  );

const allowed = (w: World) =>
  cards(w, "SELECT request, thread, ask FROM access_grants WHERE always = 0");

const labels = (ask: AccessAsk) =>
  ask.things.flatMap((t) => (t.kind === "env" ? [t.label] : []));

const ask: Act = async (w, r, app, step) => {
  const t = some(app, r);
  if (!t) return "no thread";
  const mark = w.ledger.mark(step);
  const label = `key ${mark}`;
  await app.call({
    op: "set_env",
    label,
    var: `KEY_${mark.toUpperCase()}`,
    value: `value of ${mark}`,
  });
  const lends = t.machine !== w.computer.machine && r.chance(0.4);
  const input = {
    env: [label],
    ...(lends ? { computers: ["laptop"] } : {}),
    hours: r.int(1, 24),
    why: "to test access",
  };
  const text = `mcp access_request ${JSON.stringify(input)}`;
  const said = await say(w, app, step, t.id, "tool", busy(t), 0, text);
  return `${label}: ${said}`;
};

async function respond(
  w: World,
  app: App,
  card: Card,
  response: RequestResponse,
) {
  const { request, thread, ask: shown } = card;
  await app.call({ op: "respond", thread, request, response, shown });
  const label = labels(shown)[0];
  w.ledger.answers.push({ request, thread, label, response });
}

const decide: Act = async (w, r, app) => {
  for (let i = 0; i < 40 && !waiting(w).length; i++) await sleep(100);
  const card = r.pick(waiting(w));
  if (!card) return "no card waits";
  const how = r.weighted<RequestResponse>([
    [6, { type: "allow", always: false }],
    [card.ask.always ? 2 : 0, { type: "allow", always: true }],
    [3, { type: "deny" }],
  ]);
  if (r.chance(0.3)) {
    const other = r.pick(w.apps)!;
    const both = [respond(w, app, card, how), respond(w, other, card, how)];
    const said = await Promise.allSettled(both);
    const n = said.filter((s) => s.status === "fulfilled").length;
    return `two apps said ${JSON.stringify(how)} to ${card.request}: ${n} counted`;
  }
  await respond(w, app, card, how);
  return `said ${JSON.stringify(how)} to ${labels(card.ask)} in ${card.thread.slice(-6)}`;
};

const endNow: Act = async (w, r, app) => {
  const card = r.pick(allowed(w));
  if (!card) return "nothing is allowed";
  await app.call({
    op: "end_access",
    thread: card.thread,
    request: card.request,
  });
  return `ended ${labels(card.ask)} in ${card.thread.slice(-6)}`;
};

const changeKey: Act = async (w, r, app) => {
  const card = r.pick([...allowed(w), ...waiting(w)]);
  const thing = card?.ask.things.find((t) => t.kind === "env");
  if (!thing) return "no key is asked for";
  if (r.chance(0.5)) await app.call({ op: "delete_env", key: thing.key });
  else
    await app.call({
      op: "set_env",
      key: thing.key,
      label: `${thing.label} again`,
      var: thing.var,
    });
  return `changed ${thing.label}`;
};

const useComputer: Act = async (w, r, app, step) => {
  const card = r.pick(
    allowed(w).filter((c) => c.ask.things.some((t) => t.kind === "computer")),
  );
  const t = app.threads().find((x) => x.id === card?.thread);
  if (!t) return "no computer is lent";
  const mark = w.ledger.mark(step);
  w.ledger.children.push({ mark, parent: t.id, step });
  const input = {
    prompt: `echo ${mark} done`,
    on: "laptop",
    wake: r.pick(["each", "never"]),
  };
  const text = `mcp threads_start ${JSON.stringify(input)}`;
  return say(w, app, step, t.id, "tool", busy(t), 0, text);
};

export const ACCESS_ACTIONS: readonly (readonly [
  number,
  readonly [string, Act],
])[] = [
  [8, ["ask for access", ask]],
  [7, ["answer a card", decide]],
  [2, ["end access", endNow]],
  [1, ["change a key", changeKey]],
  [2, ["use a lent computer", useComputer]],
];

const words = (input: InputPart[]) =>
  input.map((p) => (p.type === "text" ? p.text : "")).join("\n");

function heard(events: StoredEvent[], starts: string, label: string) {
  const unread = new Set(
    events.flatMap((e) => (e.kind === "unread" ? [e.item] : [])),
  );
  const finished = new Set(
    events.flatMap((e) =>
      e.kind === "turn_completed" && e.outcome === "completed" ? [e.turn] : [],
    ),
  );
  const said = new Map<string, boolean>();
  for (const e of events) {
    const [id, text] =
      e.kind === "turn_started"
        ? [`${e.turn}:input`, words(e.input)]
        : e.kind === "item_completed" && e.item.type === "user_message"
          ? [e.item.id, words(e.item.content)]
          : ["", ""];
    if (!id || unread.has(id) || !("turn" in e)) continue;
    if (!text.startsWith(starts) || !text.includes(label)) continue;
    const whole = finished.has(e.turn) && !text.includes(NOT_YET);
    said.set(id, whole || !!said.get(id));
  }
  return { ever: said.size, whole: [...said.values()].filter(Boolean).length };
}

const NOT_YET = "isn't on this machine yet";
const TOLD = {
  allow: "[corra] The user allowed",
  deny: "[corra] The user said no",
};

export function checkAnswers(
  w: World,
  db: DatabaseSync,
  eventsOf: (thread: string) => StoredEvent[],
) {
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
  const here = new Set(
    db
      .prepare("SELECT id FROM threads")
      .all()
      .map((t) => t.id as string),
  );
  const kept = db
    .prepare("SELECT thread, text FROM hub_notes")
    .all()
    .map((n) => `${n.thread} ${n.text}`);
  const seen = new Set<string>();
  for (const a of w.ledger.answers) {
    if (!here.has(a.thread) || seen.has(a.request)) continue;
    seen.add(a.request);
    const tell = (what: string) =>
      w.fail(
        "an access card",
        `${a.label} (${a.request}) in ${a.thread}: ${what}`,
      );
    const events = eventsOf(a.thread);
    if (!events.some((e) => e.kind === "request" && e.id === a.request))
      continue;
    const answers = events.filter(
      (e) =>
        e.kind === "request_resolved" &&
        e.id === a.request &&
        e.response.type !== "cancelled",
    );
    if (answers.length > 1 || (!answers.length && !rewound.has(a.thread)))
      tell(`it shows ${answers.length} answers, and one was given`);
    const kind = a.response.type === "deny" ? "deny" : "allow";
    const told = heard(events, TOLD[kind], a.label);
    if (told.whole > 1) tell(`the agent heard ${kind} ${told.whole} times`);
    const ended = events.some(
      (e) =>
        e.kind === "request_resolved" &&
        e.id === a.request &&
        e.response.type === "cancelled",
    );
    const excused =
      ended ||
      w.ledger.reasons.some((x) => x.thread === a.thread) ||
      kept.some((n) => n.startsWith(a.thread) && n.includes(a.label));
    if (!told.ever && !excused) tell(`the agent never heard ${kind}`);
    w.ledger.count(`access ${kind}`);
  }
}

export const keyFiles = (home: string): string[] => {
  try {
    return fs.readdirSync(path.join(home, ".corra/access"));
  } catch {
    return [];
  }
};

export function checkKeys(w: World, db: DatabaseSync) {
  const grants = new Map(
    db
      .prepare("SELECT request, thread, ask, until, placed FROM access_grants")
      .all()
      .map((g) => [(g.request as string).slice(HUB_REQUEST.length), g]),
  );
  const places = [
    ...(w.computer.on && !w.computer.asleep
      ? [{ name: "the computer", id: w.computer.machine, at: w.computer.home }]
      : []),
    ...w.cloud
      .live()
      .filter((b) => b.status === "running")
      .map((b) => ({ name: b.name, id: b.machine, at: b.home })),
  ];
  for (const { name, id, at } of places) {
    const files = keyFiles(at);
    for (const f of files) {
      const g = grants.get(f.replace(/\.env$/, ""));
      if (!g || (g.until as number) < Date.now())
        w.fail("a key", `${f} is still on ${name} and nothing allows it`);
      else if (g.placed !== id)
        w.fail(
          "a key",
          `${f} is on ${name}, and the hub put it on ${g.placed}`,
        );
    }
    for (const [request, g] of grants)
      if (
        g.placed === id &&
        labels(JSON.parse(g.ask as string)).length &&
        !files.includes(`${request}.env`)
      )
        w.fail("a key", `${request}.env should be on ${name} and isn't`);
  }
}
