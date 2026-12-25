import assert from "node:assert/strict";
import test from "node:test";
import { NotificationCenter } from "../src/main/notifications.ts";
import type { NotifyPayload } from "../src/shared/bridge.ts";

test("the main window and pop-outs passing on the same notice show it once", () => {
  let clock = 1_000_000;
  const shown: string[] = [];
  const center = new NotificationCenter(
    (p) => {
      shown.push(`${p.threadId} ${p.kind}`);
      return true;
    },
    () => clock,
  );
  const away = { onScreen: null, onClick: () => {} };
  const done: NotifyPayload = {
    threadId: "t1",
    title: "Fix the login",
    body: "I fixed the login in auth.rs.",
    kind: "done",
  };

  assert.equal(center.notify(done, away), true);
  assert.equal(center.notify(done, away), false);
  assert.equal(center.notify({ ...done }, away), false);
  assert.equal(center.notify({ ...done, threadId: "t2" }, away), true);
  assert.equal(
    center.notify(
      { ...done, kind: "waiting", body: "Wants to run rm -rf build" },
      away,
    ),
    true,
  );
  clock += 9_000;
  assert.equal(center.notify(done, away), false);
  clock += 2_000;
  assert.equal(center.notify(done, away), true);
  assert.deepEqual(shown, ["t1 done", "t2 done", "t1 waiting", "t1 done"]);
});
