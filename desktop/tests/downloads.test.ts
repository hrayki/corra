import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { Downloads, freeName, opens } from "../src/main/downloads.ts";
import type { Downloading } from "../src/shared/bridge.ts";

test("a download never replaces a file that is there, or one still coming", () => {
  const there = new Set(["/d/report.pdf", "/d/report (1).pdf", "/d/README"]);
  const name = (n: string) => freeName("/d", n, (f) => there.has(f));
  assert.equal(name("report.pdf"), "/d/report (2).pdf");
  assert.equal(name("README"), "/d/README (1)");
  assert.equal(name("../../etc/passwd"), "/d/passwd");
  assert.equal(name(".."), "/d/download");
});

test("programs and shortcuts are never offered to open", () => {
  for (const file of ["a.pdf", "A.PNG", "notes.md", "data.zip"])
    assert.ok(opens(file), file);
  for (const file of ["run.sh", "app.desktop", "x.AppImage", "a.exe", "noext"])
    assert.ok(!opens(file), file);
});

test("a finished file that was deleted since is offered again, and a strange download is left alone", (t) => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "corra-downloads-"));
  t.after(() => fs.rmSync(folder, { recursive: true, force: true }));
  const heard: Downloading[] = [];
  const downloads = new Downloads(
    () => folder,
    (d) => heard.push(d),
  );
  const saved: string[] = [];
  const item = (url: string) =>
    Object.assign(new EventEmitter(), {
      getURL: () => url,
      getURLChain: () => [url],
      getFilename: () => "report.pdf",
      getReceivedBytes: () => 3,
      getTotalBytes: () => 3,
      setSavePath: (f: string) => void saved.push(f),
      cancel: () => {},
    });
  const asked: string[] = [];
  const window = { downloadURL: (url: string) => void asked.push(url) };
  downloads.start(window, { id: "a", url: "app://x/1" });
  assert.deepEqual(asked, ["app://x/1"]);
  downloads.began(item("app://x/other"));
  assert.deepEqual(saved, []);
  const mine = item("app://x/1");
  downloads.began(mine);
  fs.writeFileSync(saved[0], "pdf");
  mine.emit("done", {}, "completed");
  assert.equal(downloads.file("a"), path.join(folder, "report.pdf"));
  fs.unlinkSync(saved[0]);
  assert.equal(downloads.file("a"), null);
  assert.deepEqual(
    heard.map((d) => d.status),
    ["running", "done", "gone"],
  );
});
