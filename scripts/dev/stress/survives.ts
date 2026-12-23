import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import { answerAll, busy, openRequests, say } from "./actions.ts";
import { until, type World } from "./world.ts";

const eventsOf = (w: World, thread: string) =>
  w.db((db) =>
    db
      .prepare("SELECT seq, ts, data FROM events WHERE thread = ? ORDER BY seq")
      .all(thread)
      .map(
        (e) =>
          ({
            seq: e.seq,
            ts: e.ts,
            ...JSON.parse(e.data as string),
          }) as StoredEvent,
      ),
  );

export async function questionsSurvive(w: World) {
  const free = w.watch
    .threads()
    .filter((t) => !t.settled_at && !t.hidden_at && !busy(t) && t.session_id);
  const laptop = w.computer.machine;
  const asked = [
    free.find((t) => t.machine === laptop),
    free.find((t) => t.machine && t.machine !== laptop),
  ].flatMap((t) => (t ? [t.id] : []));
  const step = `${w.step}.restart`;
  for (const t of asked) await say(w, w.watch, step, t, "question", false);
  const waits = (t: string) => {
    const open = openRequests(eventsOf(w, t));
    return open.size > 0 && w.watch.state.threads[t]?.status === "waiting";
  };
  await until("the questions", 180_000, () => asked.every(waits));
  const before = asked.map((t) => [...openRequests(eventsOf(w, t)).keys()]);

  await w.hub.stop("SIGTERM");
  const db = new DatabaseSync(path.join(w.hub.data, "corra.db"));
  for (const t of asked)
    db.prepare(
      "UPDATE threads SET updated_at = updated_at - 3600000 WHERE id = ?",
    ).run(t);
  db.close();
  await w.hub.start();
  const machines = asked.map((t) => w.watch.state.threads[t].machine);
  await until("the machines after the restart", 90_000, () =>
    w.db((db) =>
      machines.every(
        (m) =>
          db
            .prepare("SELECT last_seen, status FROM machines WHERE id = ?")
            .get(m!)?.status === "connected",
      ),
    ),
  );
  await until("the app after the restart", 90_000, () => w.watch.atHub);

  for (const [i, t] of asked.entries()) {
    const left = openRequests(eventsOf(w, t));
    if (before[i].some((id) => !left.has(id))) {
      w.fail(
        "a question",
        `${t} waited for an answer, and the hub's restart cancelled it`,
      );
      continue;
    }
    await answerAll(w.watch, t, eventsOf(w, t), true);
    const over = () => {
      const last = eventsOf(w, t).findLast((e) => e.kind === "turn_completed");
      return last && !busy(w.watch.state.threads[t]) ? last.outcome : undefined;
    };
    await until("the answered turn to end", 90_000, () => !!over());
    if (over() !== "completed")
      w.fail(
        "a question",
        `${t} was answered after the hub's restart, and its turn is ${over()}`,
      );
  }
  w.note(`${asked.length} questions outlived a restart`);
}
