import assert from "node:assert/strict";
import test from "node:test";
import { NotificationCenter } from "../src/main/notifications.ts";
import type { NotifyPayload } from "../src/shared/bridge.ts";

const done: NotifyPayload = {
  threadId: "t1",
  title: "Fix the login",
  body: "I fixed the login in auth.rs.",
  kind: "done",
};

function desk() {
  const log: string[] = [];
  const clicks: (() => void)[] = [];
  const clock = { now: 1_000_000 };
  const center = new NotificationCenter(
    (p, heard) => {
      log.push(`show ${p.threadId} ${p.kind}`);
      clicks.push(heard.clicked);
      return {
        close: () => {
          log.push(`close ${p.threadId} ${p.kind}`);
          heard.gone();
        },
      };
    },
    () => clock.now,
  );
  return { center, log, clicks, clock };
}

test("the main window and pop-outs passing on the same notice show it once", () => {
  const { center, log, clock } = desk();
  const away = { onScreen: null, onClick: () => {} };
  assert.equal(center.notify(done, away), true);
  assert.equal(center.notify(done, away), false);
  assert.equal(center.notify({ ...done }, away), false);
  assert.equal(center.notify({ ...done, threadId: "t2" }, away), true);
  clock.now += 9_000;
  assert.equal(center.notify(done, away), false);
  clock.now += 2_000;
  assert.equal(center.notify(done, away), true);
  assert.deepEqual(log, [
    "show t1 done",
    "show t2 done",
    "show t1 done",
    "close t1 done",
  ]);
});

test("a thread's notice goes away once the thread is read, and never closes a newer one", () => {
  const { center, log, clicks } = desk();
  const opened: string[] = [];
  const away = { onScreen: null, onClick: (id: string) => opened.push(id) };
  center.notify(done, away);
  center.notify({ ...done, kind: "waiting", body: "Wants to run rm" }, away);
  center.read("t2");
  center.read(null);
  assert.deepEqual(log, ["show t1 done", "show t1 waiting", "close t1 done"]);
  center.read("t1");
  center.read("t1");
  assert.deepEqual(log.slice(3), ["close t1 waiting"]);

  center.notify({ ...done, threadId: "t3" }, away);
  clicks.at(-1)!();
  center.read("t3");
  assert.deepEqual(opened, ["t3"]);
  assert.deepEqual(log.slice(4), ["show t3 done"]);
});
