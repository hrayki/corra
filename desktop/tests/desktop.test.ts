import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import zlib from "node:zlib";
import { blobSrc } from "../../web/src/lib/upload.ts";
import type { HubToApp } from "../../web/src/proto/HubToApp.ts";

import { ConfigStore, hubPartition } from "../src/main/config.ts";
import { LocalSocketClient } from "../src/main/localSocket.ts";
import { WindowPipes, type PipeEvent } from "../src/main/localPipe.ts";
import {
  CORRA_APP_ORIGIN,
  handleCorraAppRequest,
  isAppPage,
  resolveStaticAsset,
  setHubAuthToken,
} from "../src/main/protocol.ts";
import { pairRunner, runnerPaths } from "../src/main/runner.ts";
import {
  DesktopUpdater,
  ASSET,
  isNewer,
  relaunchOptions,
  supportsMlDsa87,
  validVersion,
  verifyReleaseSignature,
  verifySha256Sums,
} from "../src/main/updater.ts";
import { launchArgv, parseCliTrigger, parseCorraUrl } from "../src/main/cli.ts";
import { makeTestReleaseKeys, sha256 } from "./release.ts";

function firstSnapshot(client: LocalSocketClient): Promise<void> {
  return new Promise((resolve) => {
    client.on("message", (m: HubToApp) => {
      if (m.t === "snapshot") resolve();
    });
  });
}

test("a second launch opens the thread it named even when Chromium reorders its arguments", () => {
  const reordered = [
    "/opt/corra/corra-desktop",
    "--thread",
    "--allow-file-access-from-files",
    "abc-123",
  ];
  const sent = { argv: ["/opt/corra/corra-desktop", "--thread", "abc-123"] };
  assert.deepEqual(parseCliTrigger(launchArgv(sent, reordered)), {
    kind: "navigate",
    hash: "#/t/abc-123",
  });
  assert.deepEqual(launchArgv(null, reordered), reordered);
});

test("a corra://pair link only focuses the window and never pairs", () => {
  const link = "corra://pair?hub=https%3A%2F%2Fevil.test&code=ABCD1234";
  assert.deepEqual(parseCorraUrl(link), { kind: "focus" });
  assert.deepEqual(parseCliTrigger(["corra-desktop", link]), {
    kind: "focus",
  });
});

test("a config file that can't be read is kept aside, not overwritten", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-cfg-"));
  try {
    const file = path.join(dir, "config.json");
    const torn =
      '{"hubs": [{"id": "a", "name": "Work", "url": "https://work.exa';
    fs.writeFileSync(file, torn);
    const store = new ConfigStore(dir);
    assert.deepEqual(store.listHubs(), []);
    store.addHub({ name: "Home", url: "https://home.example.test" });
    assert.equal(fs.readFileSync(`${file}.unreadable`, "utf8"), torn);
    assert.equal(new ConfigStore(dir).listHubs()[0]?.name, "Home");

    const other = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-cfg-"));
    try {
      fs.mkdirSync(path.join(other, "config.json"));
      const fresh = new ConfigStore(other);
      assert.deepEqual(fresh.listHubs(), []);
      fresh.addHub({ name: "Home", url: "https://home.example.test" });
      assert.ok(
        fs.statSync(path.join(other, "config.json.unreadable")).isDirectory(),
      );
      assert.equal(new ConfigStore(other).listHubs()[0]?.name, "Home");
    } finally {
      fs.rmSync(other, { recursive: true, force: true });
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("config store manages multiple hubs with isolated partitions", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-cfg-"));
  try {
    const store = new ConfigStore(dir);
    assert.equal(store.activeHub(), null);

    const h1 = store.addHub({
      name: "Work",
      url: "https://work.example.test/",
    });
    const h2 = store.addHub({ name: "Home", url: "https://home.example.test" });
    assert.equal(h1.url, "https://work.example.test");
    assert.equal(store.activeHub()?.id, h2.id);
    assert.notEqual(hubPartition(h1.id), hubPartition(h2.id));
    assert.ok(hubPartition(h1.id).startsWith("persist:hub-"));

    store.switchHub(h1.id);
    store.update({ zoomLevel: 1.5 });
    const reloaded = new ConfigStore(dir);
    assert.equal(reloaded.activeHub()?.id, h1.id);
    assert.equal(reloaded.listHubs().length, 2);
    assert.equal(reloaded.get().zoomLevel, 1.5);

    const older = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-old-"));
    try {
      fs.writeFileSync(
        path.join(older, "config.json"),
        JSON.stringify({ hubs: [], activeHubId: null, closeToTray: true }),
      );
      assert.equal(new ConfigStore(older).get().zoomLevel, 0);
    } finally {
      fs.rmSync(older, { recursive: true, force: true });
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("corra-app protocol serves bundled UI safely and proxies hub auth requests", async () => {
  const webDir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-web-"));
  try {
    fs.mkdirSync(path.join(webDir, "assets"), { recursive: true });
    fs.writeFileSync(path.join(webDir, "index.html"), "<html>ok</html>");
    fs.writeFileSync(
      path.join(webDir, "assets", "app.js"),
      "console.log('hi')",
    );

    assert.equal(
      resolveStaticAsset(webDir, "/assets/app.js")?.contentType,
      "text/javascript; charset=utf-8",
    );
    assert.equal(resolveStaticAsset(webDir, "/../../etc/passwd"), null);
    assert.equal(
      resolveStaticAsset(webDir, "/unknown/route")?.filePath,
      path.join(webDir, "index.html"),
    );

    const idxRes = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/`),
      { webDir: () => webDir, activeHubUrl: () => null },
    );
    assert.equal(idxRes.status, 200);
    assert.equal(await idxRes.text(), "<html>ok</html>");

    const noHub = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/auth/state`),
      { webDir: () => webDir, activeHubUrl: () => null },
    );
    assert.equal(noHub.status, 503);

    const proxied = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/auth/state`, {
        headers: { authorization: "Bearer cs_tok" },
      }),
      {
        webDir: () => webDir,
        activeHubUrl: () => "https://hub.example.test",
        fetchImpl: async (input, init) => {
          assert.equal(String(input), "https://hub.example.test/auth/state");
          assert.equal(
            new Headers(init?.headers).get("authorization"),
            "Bearer cs_tok",
          );
          return new Response(JSON.stringify({ signed_in: true }), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        },
      },
    );
    assert.equal(proxied.status, 200);
    assert.deepEqual(await proxied.json(), { signed_in: true });

    const offline = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/auth/state`),
      {
        webDir: () => webDir,
        activeHubUrl: () => "https://hub.example.test",
        fetchImpl: async () => {
          throw new Error("ECONNREFUSED");
        },
      },
    );
    assert.equal(offline.status, 502);
  } finally {
    fs.rmSync(webDir, { recursive: true, force: true });
  }
});

test("Desktop signs proxied blob requests with the shared token, forgets refused tokens, and never caches failures", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-blob-"));
  const webDir = path.join(home, "web");
  fs.mkdirSync(webDir, { recursive: true });
  fs.writeFileSync(path.join(webDir, "index.html"), "<html>ok</html>");
  const png = Buffer.from([
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3,
  ]);
  const sha = crypto.createHash("sha256").update(png).digest("hex");
  const seen: Array<{ url: string; auth: string | undefined }> = [];
  let accepted = "Bearer saved";
  const server = http.createServer((req, res) => {
    seen.push({ url: req.url ?? "", auth: req.headers.authorization });
    if (req.url === "/auth/logout") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end("{}");
      return;
    }
    if (req.headers.authorization !== accepted) {
      res.writeHead(401, {
        "content-type": "text/plain",
        "cache-control": "public, max-age=600",
      });
      res.end("unauthorized");
      return;
    }
    res.writeHead(200, {
      "content-type": "image/png",
      "cache-control": "private, max-age=31536000, immutable",
    });
    res.end(png);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as net.AddressInfo).port;
  const hubUrl = `http://127.0.0.1:${port}`;
  const otherHub = "https://other-hub.example.test";
  const opts = { webDir: () => webDir, activeHubUrl: () => hubUrl };
  const fetchBlob = () =>
    handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}${blobSrc(sha, "image/png")}`),
      opts,
    );
  let closed = false;
  try {
    setHubAuthToken(otherHub, "other");
    const notShared = await fetchBlob();
    assert.equal(notShared.status, 401);
    await notShared.text();
    assert.equal(seen.at(-1)?.auth, undefined);
    setHubAuthToken(otherHub, null);

    setHubAuthToken(`${hubUrl}/`, "saved");
    const first = await fetchBlob();
    assert.equal(first.status, 200);
    assert.equal(first.headers.get("content-type"), "image/png");
    assert.deepEqual(Buffer.from(await first.arrayBuffer()), png);
    assert.equal(seen.at(-1)?.auth, "Bearer saved");

    accepted = "Bearer rotated";
    setHubAuthToken(hubUrl, "rotated");
    const rotated = await fetchBlob();
    assert.equal(rotated.status, 200);
    await rotated.arrayBuffer();
    assert.equal(seen.at(-1)?.auth, "Bearer rotated");

    setHubAuthToken(hubUrl, "stale");
    const denied = await fetchBlob();
    assert.equal(denied.status, 401);
    assert.equal(denied.headers.get("cache-control"), "no-store");
    await denied.text();
    assert.equal(seen.at(-1)?.auth, "Bearer stale");
    const afterDenied = await fetchBlob();
    assert.equal(afterDenied.status, 401);
    assert.equal(afterDenied.headers.get("cache-control"), "no-store");
    await afterDenied.text();
    assert.equal(seen.at(-1)?.auth, undefined);

    setHubAuthToken(hubUrl, "saved");
    accepted = "Bearer saved";
    const logout = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/auth/logout`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          authorization: "Bearer saved",
        },
        body: "{}",
      }),
      opts,
    );
    assert.equal(logout.status, 200);
    await logout.text();
    assert.equal(seen.at(-1)?.url, "/auth/logout");
    assert.equal(seen.at(-1)?.auth, "Bearer saved");
    const afterLogout = await fetchBlob();
    assert.equal(afterLogout.status, 401);
    assert.equal(afterLogout.headers.get("cache-control"), "no-store");
    await afterLogout.text();
    assert.equal(seen.at(-1)?.auth, undefined);

    setHubAuthToken(hubUrl, "saved");
    const loggedOutRemembered = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/auth/logout`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: "{}",
      }),
      opts,
    );
    assert.equal(loggedOutRemembered.status, 200);
    await loggedOutRemembered.text();
    assert.equal(seen.at(-1)?.url, "/auth/logout");
    assert.equal(seen.at(-1)?.auth, "Bearer saved");
    const afterRemembered = await fetchBlob();
    assert.equal(afterRemembered.status, 401);
    await afterRemembered.text();
    assert.equal(seen.at(-1)?.auth, undefined);

    await new Promise<void>((resolve) => server.close(() => resolve()));
    closed = true;
    const unreachable = await fetchBlob();
    assert.equal(unreachable.status, 502);
    assert.equal(unreachable.headers.get("cache-control"), "no-store");
    await unreachable.text();
    const noHub = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}${blobSrc(sha, "image/png")}`),
      { ...opts, activeHubUrl: () => null },
    );
    assert.equal(noHub.status, 503);
    assert.equal(noHub.headers.get("cache-control"), "no-store");
    await noHub.text();
  } finally {
    setHubAuthToken(otherHub, null);
    setHubAuthToken(hubUrl, null);
    if (!closed) {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an answer the hub compressed arrives whole", async () => {
  const text = JSON.stringify({ path: "/up/" + "notes ".repeat(500) });
  const server = http.createServer((_req, res) => {
    const packed = zlib.gzipSync(text);
    res.writeHead(200, {
      "content-type": "application/json",
      "content-encoding": "gzip",
      "content-length": packed.length,
    });
    res.end(packed);
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  try {
    const { port } = server.address() as net.AddressInfo;
    const res = await handleCorraAppRequest(
      new Request("corra-app://local/auth/state"),
      {
        webDir: () => os.tmpdir(),
        activeHubUrl: () => `http://127.0.0.1:${port}`,
      },
    );
    const said = res.headers.get("content-length");
    const body = await res.text();
    assert.equal(body, text);
    assert.ok(said === null || Number(said) === Buffer.byteLength(text));
  } finally {
    server.close();
  }
});

test("only Corra's own page counts as Corra", () => {
  for (const [url, own] of [
    ["corra-app://local/#/t/1", true],
    ["corra-app://local/?popout=1#/t/1", true],
    ["corra-app://local/page.html", false],
    ["corra-app://local.evil.test/", false],
    ["https://local/", false],
    ["file:///", false],
    ["data:text/html,hi", false],
  ] as const) {
    assert.equal(isAppPage(url), own, url);
  }
  assert.equal(
    isAppPage("http://127.0.0.1:7820/#/", "http://127.0.0.1:7820/"),
    true,
  );
  assert.equal(
    isAppPage("http://127.0.0.1:7999/", "http://127.0.0.1:7820"),
    false,
  );
});

test("Desktop's page may talk to its own hub's socket and no other", async () => {
  const webDir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-web-"));
  try {
    fs.writeFileSync(path.join(webDir, "index.html"), "<html>ok</html>");
    for (const [hub, sources] of [
      ["https://hub.example.test", "'self' data: wss://hub.example.test"],
      ["http://127.0.0.1:8080", "'self' data: ws://127.0.0.1:8080"],
      [null, "'self' data:"],
    ] as const) {
      const page = await handleCorraAppRequest(
        new Request(`${CORRA_APP_ORIGIN}/`),
        { webDir: () => webDir, activeHubUrl: () => hub },
      );
      const policy = page.headers.get("content-security-policy") ?? "";
      assert.ok(policy.split("; ").includes(`connect-src ${sources}`), policy);
    }
  } finally {
    fs.rmSync(webDir, { recursive: true, force: true });
  }
});

test("a theme picked once is kept on the computer and still opens without the hub", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-themes-"));
  const webDir = path.join(home, "web");
  fs.mkdirSync(webDir);
  fs.writeFileSync(path.join(webDir, "scene.html"), "<canvas></canvas>");
  const asked: string[] = [];
  let hub: string | null = "https://hub.example.test";
  const get = (at: string) =>
    handleCorraAppRequest(new Request(`${CORRA_APP_ORIGIN}${at}`), {
      webDir: () => webDir,
      activeHubUrl: () => hub,
      themesDir: () => path.join(home, "themes"),
      fetchImpl: async (url) => {
        asked.push(String(url));
        return new Response(
          String(url).endsWith("/themes") ? "[1]" : "scene()",
        );
      },
    });
  try {
    const file = "/themes/harbor/a1b2/scene.js";
    assert.equal(await (await get("/themes")).text(), "[1]");
    assert.equal(await (await get(file)).text(), "scene()");
    assert.deepEqual(asked, [
      "https://hub.example.test/themes",
      `https://hub.example.test${file}`,
    ]);
    hub = null;
    assert.equal(await (await get("/themes")).text(), "[1]");
    const kept = await get(file);
    assert.equal(await kept.text(), "scene()");
    assert.match(kept.headers.get("content-type") ?? "", /^text\/plain/);
    assert.match(kept.headers.get("content-security-policy") ?? "", /sandbox/);
    assert.equal((await get("/themes/harbor/a1b2/other.css")).status, 502);
    assert.equal((await get("/themes/a/b/..%2f..%2fconfig.json")).status, 404);
    const scene = await get("/scene.html");
    assert.match(
      scene.headers.get("content-security-policy") ?? "",
      /^sandbox allow-scripts; default-src 'none'/,
    );
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a photo sent on a computer without its hub lands in the runner's uploads and shows from the runner's shelf", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-local-"));
  const dirs = {
    uploads: path.join(home, "uploads"),
    blobs: path.join(home, "blobs"),
  };
  const thread = "0192f3a4-5b6c-7d8e-9f01-23456789abcd";
  const opts = {
    webDir: () => home,
    activeHubUrl: () => null,
    localDirs: () => dirs,
  };
  try {
    const photo = crypto.randomBytes(300_000);
    const sent = await handleCorraAppRequest(
      new Request(
        `${CORRA_APP_ORIGIN}/local-upload/${thread}?name=${encodeURIComponent("../IMG_0001.HEIC")}`,
        { method: "POST", body: photo },
      ),
      opts,
    );
    assert.equal(sent.status, 200);
    const saved = (await sent.json()) as {
      name: string;
      path: string;
      size: number;
    };
    assert.equal(saved.name, "IMG_0001.HEIC");
    assert.equal(saved.size, photo.length);
    assert.equal(path.dirname(saved.path), path.join(dirs.uploads, thread));
    assert.match(path.basename(saved.path), /^[0-9a-f]{8}-IMG_0001\.HEIC$/);
    assert.deepEqual(fs.readFileSync(saved.path), photo);
    assert.deepEqual(fs.readdirSync(path.join(dirs.uploads, thread)), [
      path.basename(saved.path),
    ]);

    const escape = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/local-upload/..%2F..%2Fetc?name=x`, {
        method: "POST",
        body: "x",
      }),
      opts,
    );
    assert.equal(escape.status, 404);

    const jpeg = Buffer.concat([
      Buffer.from([0xff, 0xd8, 0xff]),
      crypto.randomBytes(1000),
    ]);
    const sha = crypto.createHash("sha256").update(jpeg).digest("hex");
    fs.mkdirSync(path.join(dirs.blobs, sha.slice(0, 2)), { recursive: true });
    fs.writeFileSync(path.join(dirs.blobs, sha.slice(0, 2), sha), jpeg);
    const shown = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}${blobSrc(sha, "image/jpeg")}`),
      opts,
    );
    assert.equal(shown.status, 200);
    assert.equal(shown.headers.get("content-type"), "image/jpeg");
    assert.deepEqual(Buffer.from(await shown.arrayBuffer()), jpeg);

    const other = "ab".repeat(32);
    fs.mkdirSync(path.join(dirs.blobs, "ab"), { recursive: true });
    fs.writeFileSync(path.join(dirs.blobs, "ab", other), "not what it says");
    const corrupt = await handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}${blobSrc(other, "image/png")}`),
      opts,
    );
    assert.equal(corrupt.status, 503);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("local socket client speaks native AppRequest and HubToApp messages", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-sock-"));
  const sockPath = path.join(dir, "local.sock");
  const server = net.createServer((socket) => {
    socket.write(
      JSON.stringify({
        t: "snapshot",
        projects: [{ id: "p1", name: "This computer" }],
        machines: [{ id: "m1", name: "workstation", connected: true }],
        threads: [],
        local_unsynced: 2,
      }) + "\n",
    );
    let buf = "";
    socket.on("data", (chunk) => {
      buf += chunk.toString("utf8");
      let nl = buf.indexOf("\n");
      while (nl >= 0) {
        const line = buf.slice(0, nl).trim();
        buf = buf.slice(nl + 1);
        if (line) {
          const req = JSON.parse(line) as { id: number; op: string };
          if (req.op === "list_folders") {
            socket.write(
              JSON.stringify({
                t: "reply",
                id: req.id,
                ok: {
                  entries: [
                    { name: "repo", path: "/home/u/repo", is_git: true },
                  ],
                },
              }) + "\n",
            );
            socket.write(
              JSON.stringify({
                t: "thread",
                thread: { id: "t1", title: "Local work" },
              }) + "\n",
            );
          } else {
            socket.write(
              JSON.stringify({ t: "reply", id: req.id, err: "unknown op" }) +
                "\n",
            );
          }
        }
        nl = buf.indexOf("\n");
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));

  const client = new LocalSocketClient(sockPath);
  const messages: Record<string, unknown>[] = [];
  const connEvents: boolean[] = [];
  client.on("message", (m) => messages.push(m));
  client.on("connected", (up) => connEvents.push(up));
  const snapshotCame = firstSnapshot(client);
  client.start();
  try {
    await snapshotCame;

    assert.equal(client.lastSnapshot?.t, "snapshot");
    assert.deepEqual(connEvents, [true]);

    const res = await client.call<{ entries: { name: string }[] }>({
      op: "list_folders",
      machine: "m1",
    });
    assert.equal(res.entries[0]?.name, "repo");
    await assert.rejects(() => client.call({ op: "bad_op" }), /unknown op/);
    assert.ok(messages.some((m) => m.t === "thread"));
  } finally {
    client.stop();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("each window's runner pipe gets only its own lines and only its current pipe closes", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-pipe-"));
  const sockPath = path.join(dir, "local.sock");
  const serverSockets = new Map<number, net.Socket>();
  const server = net.createServer((socket) => {
    let buf = "";
    let windowId: number | null = null;
    socket.on("data", (chunk) => {
      buf += chunk.toString("utf8");
      let nl = buf.indexOf("\n");
      while (nl >= 0) {
        const line = buf.slice(0, nl).trim();
        buf = buf.slice(nl + 1);
        if (line) {
          const msg = JSON.parse(line) as { window: number };
          windowId = msg.window;
          serverSockets.set(windowId, socket);
          socket.write(JSON.stringify({ window: windowId }) + "\n");
        }
        nl = buf.indexOf("\n");
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));

  const events = new Map<number, PipeEvent[]>();
  const waiters: Array<() => void> = [];
  const changed = () => {
    for (const w of waiters.splice(0)) w();
  };
  const waitFor = (check: () => boolean): Promise<void> =>
    check()
      ? Promise.resolve()
      : new Promise((resolve) => {
          const run = () => {
            if (check()) resolve();
            else waiters.push(run);
          };
          waiters.push(run);
        });
  const pipes = new WindowPipes(
    async () => sockPath,
    (windowId, event) => {
      const list = events.get(windowId) ?? [];
      list.push(event);
      events.set(windowId, list);
      changed();
    },
  );
  const linesOf = (windowId: number, pipe?: number) =>
    (events.get(windowId) ?? []).flatMap((e) =>
      e.kind === "line" && (pipe === undefined || e.pipe === pipe)
        ? [e.line]
        : [],
    );
  const connected = (windowId: number, pipe: number) =>
    (events.get(windowId) ?? []).some(
      (e) => e.kind === "connected" && e.pipe === pipe && e.up,
    );
  try {
    await Promise.all([pipes.open(1, 11), pipes.open(2, 21)]);
    await waitFor(() => connected(1, 11) && connected(2, 21));
    pipes.send(1, 11, JSON.stringify({ window: 1 }));
    pipes.send(2, 21, JSON.stringify({ window: 2 }));
    await waitFor(() => linesOf(1).length === 1 && linesOf(2).length === 1);
    assert.deepEqual(
      linesOf(1).map((l) => JSON.parse(l)),
      [{ window: 1 }],
    );
    assert.deepEqual(
      linesOf(2).map((l) => JSON.parse(l)),
      [{ window: 2 }],
    );

    const second = serverSockets.get(2);
    assert.ok(second);
    const closedFromServer = new Promise<void>((resolve) => {
      second.once("close", () => resolve());
    });
    pipes.close(2, 21);
    await closedFromServer;
    assert.equal(linesOf(2).length, 1);
    assert.throws(
      () => pipes.send(2, 21, JSON.stringify({ window: 2 })),
      /isn't open/,
    );

    await pipes.open(1, 12);
    await waitFor(() => connected(1, 12));
    pipes.close(1, 11);
    assert.throws(
      () => pipes.send(1, 11, JSON.stringify({ window: 1 })),
      /isn't open/,
    );
    pipes.send(1, 12, JSON.stringify({ window: 1 }));
    await waitFor(() => linesOf(1, 12).length === 1);
    assert.equal(linesOf(1, 11).length, 1);
  } finally {
    pipes.closeAll();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a runner line split inside a character arrives whole", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-utf8-"));
  const sockPath = path.join(dir, "local.sock");
  const line = JSON.stringify({ text: "日本語😀".repeat(4) });
  const bytes = Buffer.from(line + "\n", "utf8");
  const cut = Buffer.byteLength('{"text":"日') + 1;
  const server = net.createServer((socket) => {
    socket.write(bytes.subarray(0, cut));
    setTimeout(() => socket.write(bytes.subarray(cut)), 50);
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));
  const got: string[] = [];
  let arrived: () => void = () => {};
  const done = new Promise<void>((resolve) => {
    arrived = resolve;
  });
  const pipes = new WindowPipes(
    async () => sockPath,
    (_windowId, event) => {
      if (event.kind !== "line") return;
      got.push(event.line);
      arrived();
    },
  );
  try {
    await pipes.open(1, 1);
    await done;
    assert.deepEqual(got, [line]);
  } finally {
    pipes.closeAll();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("an error the runner can't tie to a call fails the one call waiting instead of timing out", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-sock-"));
  const sockPath = path.join(dir, "local.sock");
  const server = net.createServer((socket) => {
    socket.on("data", () => {
      socket.write(
        JSON.stringify({
          t: "reply",
          id: 0,
          err: "bad app message: unknown variant `new_op`",
        }) + "\n",
      );
    });
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));
  const client = new LocalSocketClient(sockPath);
  const connected = once(client, "connected");
  client.start();
  try {
    await connected;
    await assert.rejects(
      () => client.call({ op: "new_op" }),
      /unknown variant `new_op`/,
    );
  } finally {
    client.stop();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a window loaded later gets the runner's current threads, not the ones from when the socket connected", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-sock-"));
  const sockPath = path.join(dir, "local.sock");
  const threads: { id: string }[] = [];
  const server = net.createServer((socket) => {
    socket.write(
      JSON.stringify({
        t: "snapshot",
        projects: [{ id: "p1" }],
        machines: [{ id: "m1" }],
        threads: [...threads],
      }) + "\n",
    );
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));
  const client = new LocalSocketClient(sockPath);
  const snapshotCame = firstSnapshot(client);
  client.start();
  try {
    await snapshotCame;
    const threadsOf = (m: HubToApp | null) =>
      m?.t === "snapshot" ? m.threads : undefined;
    assert.deepEqual(threadsOf(client.lastSnapshot), []);
    threads.push({ id: "t1" });
    assert.deepEqual(threadsOf(await client.snapshot()), [{ id: "t1" }]);
  } finally {
    client.stop();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("Desktop learns the runner's paths and pairs through corra-runner, passing its errors on", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-runner-"));
  const saved = process.env.CORRA_RUNNER_BIN;
  try {
    const bin = path.join(dir, "corra-runner");
    const log = path.join(dir, "args.txt");
    fs.writeFileSync(
      bin,
      [
        "#!/usr/bin/env bash",
        `printf '%s ' "$@" >> "${log}"; echo >> "${log}"`,
        'case "$1" in',
        '  paths) echo \'{"socket":"/s/local.sock","db":"/d/local.db","token":"/t","unit":"/u","uploads":"/c/uploads","blobs":"/c/blobs"}\' ;;',
        '  pair) [[ "$5" == BADCODE ]] && { echo "Error: that code has expired" >&2; exit 1; }',
        '        echo \'{"machine_id":"m1","name":"devbox","hub_url":"https://hub.example.test","token_file":"/t","service":true}\' ;;',
        "esac",
      ].join("\n"),
      { mode: 0o755 },
    );
    process.env.CORRA_RUNNER_BIN = bin;
    assert.deepEqual(await runnerPaths(), {
      socket: "/s/local.sock",
      db: "/d/local.db",
      token: "/t",
      unit: "/u",
      uploads: "/c/uploads",
      blobs: "/c/blobs",
    });
    assert.deepEqual(
      await pairRunner({
        hubUrl: "https://hub.example.test",
        code: "WXYZ2345",
        name: "devbox",
      }),
      {
        machineId: "m1",
        name: "devbox",
        hubUrl: "https://hub.example.test",
        service: true,
      },
    );
    await assert.rejects(
      () => pairRunner({ hubUrl: "https://hub.example.test", code: "BADCODE" }),
      /that code has expired/,
    );
    assert.deepEqual(
      fs
        .readFileSync(log, "utf8")
        .trim()
        .split("\n")
        .map((l) => l.trim()),
      [
        "paths",
        "pair --hub https://hub.example.test --code WXYZ2345 --json --name devbox --service",
        "pair --hub https://hub.example.test --code BADCODE --json --service",
      ],
    );
  } finally {
    if (saved === undefined) delete process.env.CORRA_RUNNER_BIN;
    else process.env.CORRA_RUNNER_BIN = saved;
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("release signature verification enforces hybrid P-384 and ML-DSA-87 signatures", () => {
  const { pubKeyJson, sign } = makeTestReleaseKeys();
  const sums = Buffer.from(
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  corra-desktop-linux-x64.tar.gz\n",
    "utf8",
  );
  const sig = sign(sums);

  verifyReleaseSignature(pubKeyJson, sums, sig);

  assert.throws(() =>
    verifyReleaseSignature(
      pubKeyJson,
      Buffer.concat([sums, Buffer.from(" ", "utf8")]),
      sig,
    ),
  );

  const parsedSig = JSON.parse(sig.toString("utf8")) as {
    version: number;
    p384: string;
    mldsa87: string;
  };
  const badP384 = Buffer.from(parsedSig.p384, "base64");
  badP384[badP384.length - 1] ^= 0xff;
  assert.throws(() =>
    verifyReleaseSignature(
      pubKeyJson,
      sums,
      Buffer.from(
        JSON.stringify({ ...parsedSig, p384: badP384.toString("base64") }),
      ),
    ),
  );

  if (supportsMlDsa87()) {
    const badPq = Buffer.from(parsedSig.mldsa87, "base64");
    badPq[10] ^= 0xff;
    assert.throws(() =>
      verifyReleaseSignature(
        pubKeyJson,
        sums,
        Buffer.from(
          JSON.stringify({ ...parsedSig, mldsa87: badPq.toString("base64") }),
        ),
      ),
    );
  }

  const other = makeTestReleaseKeys();
  assert.throws(() => verifyReleaseSignature(other.pubKeyJson, sums, sig));
});

test("desktop updater checks, verifies signed tarball, swaps atomically, and rejects tampered downloads", async () => {
  assert.equal(validVersion("../evil"), false);
  for (const [newer, older] of [
    ["2026.12.06-120000-abcdef1", "2026.12.05-120000-1234567"],
    ["v0.13.0", "2026.12.06-120000-abcdef1"],
    ["v0.10.0", "v0.9.0"],
    ["v0.13.0", "v0.13.0-rc.1"],
    ["v0.13.0", "dev"],
  ] as const) {
    assert.equal(isNewer(newer, older), true, `${newer} after ${older}`);
    assert.equal(isNewer(older, newer), false, `${older} after ${newer}`);
  }

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-upd-"));
  const installDir = path.join(dir, "desktop");
  const payloadDir = path.join(dir, "payload");
  const tarPath = path.join(dir, "corra-desktop-linux-x64.tar.gz");

  fs.mkdirSync(installDir, { recursive: true });
  fs.writeFileSync(path.join(installDir, "VERSION"), "v0.12.0\n");
  fs.writeFileSync(path.join(installDir, "marker.txt"), "old-build");

  fs.mkdirSync(payloadDir, { recursive: true });
  fs.writeFileSync(path.join(payloadDir, "marker.txt"), "new-build");
  execFileSync("tar", ["-czf", tarPath, "-C", payloadDir, "."]);

  const tarBytes = fs.readFileSync(tarPath);
  const tarSha = crypto.createHash("sha256").update(tarBytes).digest("hex");
  const nextVersion = "v0.13.0";
  const sumsBytes = Buffer.from(
    `${tarSha}  corra-desktop-linux-x64.tar.gz\n${sha256(`${nextVersion}\n`)}  VERSION\n`,
    "utf8",
  );
  verifySha256Sums(
    sumsBytes.toString("utf8"),
    "corra-desktop-linux-x64.tar.gz",
    tarSha,
  );

  const { pubKeyJson, sign } = makeTestReleaseKeys();
  const sigBytes = sign(sumsBytes);

  let tamperTar = false;
  const server = http.createServer((req, res) => {
    if (req.url === "/latest/download/VERSION") {
      res.writeHead(200, { "content-type": "text/plain" });
      res.end(`${nextVersion}\n`);
      return;
    }
    if (req.url === `/download/${nextVersion}/SHA256SUMS`) {
      res.writeHead(200, { "content-type": "text/plain" });
      res.end(sumsBytes);
      return;
    }
    if (req.url === `/download/${nextVersion}/SHA256SUMS.sig`) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(sigBytes);
      return;
    }
    if (req.url === `/download/${nextVersion}/corra-desktop-linux-x64.tar.gz`) {
      const body = tamperTar ? Buffer.from("corrupted") : tarBytes;
      res.writeHead(200, {
        "content-type": "application/gzip",
        "content-length": String(body.length),
      });
      res.end(body);
      return;
    }
    res.writeHead(404);
    res.end("not found");
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as net.AddressInfo).port;
  const releasesUrl = `http://127.0.0.1:${port}`;

  try {
    let relaunched = 0;
    const updater = new DesktopUpdater({
      installDir,
      releasesUrl,
      pubKeyJson,
      onRelaunch: () => {
        relaunched++;
      },
    });

    const checked = await updater.check();
    assert.equal(checked.status, "available");
    assert.equal(checked.availableVersion, nextVersion);

    tamperTar = true;
    const failed = await updater.install();
    assert.equal(failed.status, "failed");
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "old-build",
    );
    assert.equal(relaunched, 0);

    tamperTar = false;
    const done = await updater.install();
    assert.equal(done.status, "restarting");
    assert.equal(done.currentVersion, nextVersion);
    assert.equal(relaunched, 1);
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "new-build",
    );
    assert.equal(
      fs.readFileSync(path.join(installDir, "VERSION"), "utf8").trim(),
      nextVersion,
    );
    assert.equal(
      fs.readFileSync(path.join(`${installDir}.prev`, "marker.txt"), "utf8"),
      "old-build",
    );

    const launcher = path.join(installDir, "corra-desktop");
    fs.writeFileSync(launcher, "#!/usr/bin/env bash\n");
    assert.deepEqual(
      relaunchOptions(installDir, ["/old/electron", installDir, "--toggle"]),
      { execPath: launcher, args: ["--toggle"] },
    );
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

type FakeRelease = {
  version: string;
  sums: Buffer;
  sig: Buffer | null;
  tar: Buffer;
};

async function serveRelease(release: FakeRelease) {
  const server = http.createServer((req, res) => {
    const base = `/download/${release.version}/`;
    let body: Buffer | null = null;
    if (req.url === "/latest/download/VERSION") {
      body = Buffer.from(`${release.version}\n`);
    } else if (req.url === `${base}SHA256SUMS`) {
      body = release.sums;
    } else if (req.url === `${base}SHA256SUMS.sig`) {
      body = release.sig;
    } else if (
      req.url?.startsWith(`${base}corra-desktop-`) &&
      req.url.endsWith(".tar.gz")
    ) {
      body = release.tar;
    } else if (req.url === `${base}corra-runner`) {
      body = RUNNER;
    }
    if (!body) {
      res.writeHead(404);
      res.end("not found");
      return;
    }
    res.writeHead(200, { "content-length": String(body.length) });
    res.end(body);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as net.AddressInfo).port;
  return {
    url: `http://127.0.0.1:${port}`,
    close: () => new Promise<void>((resolve) => server.close(() => resolve())),
  };
}

const RUNNER = Buffer.from("#!/bin/sh\necho corra-runner\n");

function makeReleaseFixture(dir: string) {
  const installDir = path.join(dir, "desktop");
  const payloadDir = path.join(dir, "payload");
  const tarPath = path.join(dir, "release.tar.gz");
  fs.mkdirSync(installDir, { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "VERSION"),
    "2026.12.05-100000-1111111\n",
  );
  fs.writeFileSync(path.join(installDir, "marker.txt"), "old-build");
  fs.mkdirSync(payloadDir, { recursive: true });
  fs.writeFileSync(path.join(payloadDir, "marker.txt"), "new-build");
  execFileSync("tar", ["-czf", tarPath, "-C", payloadDir, "."]);
  const tar = fs.readFileSync(tarPath);
  const sumsFor = (asset: string, versionLine: string | null) =>
    Buffer.from(
      `${sha256(tar)}  ${asset}\n${sha256(RUNNER)}  corra-runner\n` +
        (versionLine === null
          ? ""
          : `${sha256(`${versionLine}\n`)}  VERSION\n`),
      "utf8",
    );
  return { installDir, tar, sumsFor };
}

test("checking for updates while one downloads leaves the download alone", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-upd-"));
  const asked: string[] = [];
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  const fetchImpl = (async (input: string | URL | Request) => {
    const url = String(input);
    asked.push(url.slice(url.lastIndexOf("/") + 1));
    if (url.endsWith("/VERSION")) {
      return new Response("2026.12.06-120000-2222222\n");
    }
    await held;
    return new Response("gone", { status: 404 });
  }) as typeof fetch;
  try {
    const updater = new DesktopUpdater({
      currentVersion: "2026.12.05-120000-1111111",
      installDir: path.join(dir, "desktop"),
      releasesUrl: "https://releases.example.test",
      fetchImpl,
    });
    const seen: string[] = [];
    updater.on("state", (st: { status: string }) => seen.push(st.status));
    assert.equal((await updater.check()).status, "available");
    const installing = updater.install();
    assert.equal(updater.state().status, "downloading");
    assert.equal((await updater.check()).status, "downloading");
    assert.equal(updater.install(), installing);
    release();
    const done = await installing;
    assert.equal(done.status, "failed");
    assert.deepEqual(asked, ["VERSION", "SHA256SUMS"]);
    assert.deepEqual(seen, ["checking", "available", "downloading", "failed"]);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function writeAll(root: string, files: Record<string, string>) {
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), text);
  }
}

const PACKS = Object.fromEntries(
  Object.entries<Record<string, string>>({
    app2: { "index.html": "app 2", "assets/new.js": "new part" },
    app3: { "index.html": "app 3", "assets/new.js": "new part" },
    whole3: { "main.txt": "main 3", "web/index.html": "app 3" },
  }).map(([name, files]) => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "corra-pack-"));
    writeAll(root, files);
    const tar = execFileSync("tar", ["-cz", "-C", root, "."]);
    fs.rmSync(root, { recursive: true });
    return [name, tar];
  }),
);

test("a check that fails after an update was found still offers it", async () => {
  let up = true;
  const updater = new DesktopUpdater({
    currentVersion: "v0.1.0",
    installDir: path.join(os.tmpdir(), "corra-desktop-nowhere", "desktop"),
    releasesUrl: "https://releases.example.test",
    fetchImpl: (async () => {
      if (up) return new Response("v0.2.0\n");
      throw new TypeError("fetch failed", { cause: new Error("offline") });
    }) as typeof fetch,
  });
  assert.equal((await updater.check()).status, "available");
  up = false;
  const after = await updater.check();
  assert.equal(after.status, "available");
  assert.equal(after.availableVersion, "v0.2.0");
  assert.ok(after.error);
});

test("a release that changes only the app replaces the app alone, by itself once the hub has it", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-app-"));
  const installDir = path.join(dir, "desktop");
  const shell = "a".repeat(64);
  const here = (name: string) =>
    fs.readFileSync(path.join(installDir, name), "utf8").trim();
  writeAll(installDir, {
    VERSION: "v0.1.0\n",
    DESKTOP: `${shell}\n`,
    "main.txt": "main 1",
    "web/index.html": "app 1",
    "web/assets/old.js": "old part",
  });
  const releases: Record<string, Record<string, Buffer>> = {
    "v0.2.0": {
      "corra-web.tar.gz": PACKS.app2,
      DESKTOP: Buffer.from(`${shell}\n`),
    },
    "v0.3.0": {
      "corra-web.tar.gz": PACKS.app3,
      DESKTOP: Buffer.from(`${"b".repeat(64)}\n`),
      "corra-desktop-linux-x64.tar.gz": PACKS.whole3,
    },
  };
  const { pubKeyJson, sign } = makeTestReleaseKeys();
  for (const [version, files] of Object.entries(releases)) {
    files.VERSION = Buffer.from(`${version}\n`);
    files.SHA256SUMS = Buffer.from(
      Object.entries(files)
        .map(([name, bytes]) => `${sha256(bytes)}  ${name}\n`)
        .join(""),
    );
    files["SHA256SUMS.sig"] = sign(files.SHA256SUMS);
  }
  let latest = "v0.2.0";
  const asked: string[] = [];
  const fetchImpl = (async (input: string | URL | Request) => {
    const [version, name] = String(input).split("/").slice(-2);
    asked.push(name);
    if (version === "download") return new Response(`${latest}\n`);
    const file = releases[version]?.[name];
    return file
      ? new Response(new Uint8Array(file))
      : new Response("", { status: 404 });
  }) as typeof fetch;
  let relaunched = 0;
  let swapped = 0;
  const updater = new DesktopUpdater({
    installDir,
    releasesUrl: "https://releases.example.test",
    pubKeyJson,
    fetchImpl,
    onRelaunch: () => relaunched++,
  });
  updater.on("swapped", () => swapped++);
  try {
    assert.equal((await updater.check()).appOnly, true);

    const good = releases["v0.2.0"]["corra-web.tar.gz"];
    releases["v0.2.0"]["corra-web.tar.gz"] = Buffer.from("tampered");
    assert.equal((await updater.follow("v0.2.0")).currentVersion, "v0.1.0");
    assert.equal(here("web/index.html"), "app 1");
    releases["v0.2.0"]["corra-web.tar.gz"] = good;

    assert.equal((await updater.follow("v0.1.0")).currentVersion, "v0.1.0");
    assert.equal((await updater.follow("v0.2.0")).currentVersion, "v0.2.0");
    assert.deepEqual(
      [here("web/index.html"), here("VERSION"), here("main.txt")],
      ["app 2", "v0.2.0", "main 1"],
    );
    assert.deepEqual([swapped, relaunched], [1, 0]);
    assert.equal(asked.includes("corra-desktop-linux-x64.tar.gz"), false);
    const part = await handleCorraAppRequest(
      new Request("corra-app://local/assets/old.js"),
      { webDir: () => path.join(installDir, "web"), activeHubUrl: () => null },
    );
    assert.equal(await part.text(), "old part");

    latest = "v0.3.0";
    assert.equal((await updater.follow("v0.3.0")).currentVersion, "v0.2.0");
    assert.equal((await updater.check()).appOnly, false);
    assert.equal((await updater.install()).status, "restarting");
    assert.deepEqual(
      [here("web/index.html"), here("main.txt"), relaunched],
      ["app 3", "main 3", 1],
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("desktop updater refuses unsigned releases and a VERSION the signed SHA256SUMS doesn't name", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-sig-"));
  const { installDir, tar, sumsFor } = makeReleaseFixture(dir);
  const asset = "corra-desktop-linux-x64.tar.gz";
  const nextVersion = "2026.12.06-120000-2222222";
  const { pubKeyJson, sign } = makeTestReleaseKeys();
  const goodSums = sumsFor(asset, nextVersion);
  const release: FakeRelease = {
    version: nextVersion,
    sums: goodSums,
    sig: null,
    tar,
  };
  const server = await serveRelease(release);
  let relaunched = 0;
  const updater = () =>
    new DesktopUpdater({
      installDir,
      releasesUrl: server.url,
      pubKeyJson,
      onRelaunch: () => {
        relaunched++;
      },
    });
  const untouched = () => {
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "old-build",
    );
    assert.equal(relaunched, 0);
  };

  try {
    const unsigned = await updater().install();
    assert.equal(unsigned.status, "failed");
    untouched();

    release.sums = sumsFor(asset, "2026.12.04-090000-0000000");
    release.sig = sign(release.sums);
    const otherVersion = await updater().install();
    assert.equal(otherVersion.status, "failed");
    untouched();

    release.sums = sumsFor(asset, null);
    release.sig = sign(release.sums);
    const noVersion = await updater().install();
    assert.equal(noVersion.status, "failed");
    untouched();

    release.sums = goodSums;
    release.sig = sign(goodSums);
    const done = await updater().install();
    assert.equal(done.status, "restarting");
    assert.equal(relaunched, 1);
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "new-build",
    );
  } finally {
    await server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("install-desktop.sh refuses a VERSION that SHA256SUMS doesn't list and installs one it does", async () => {
  const script = path.resolve(
    import.meta.dirname,
    "..",
    "..",
    "scripts",
    "install-desktop.sh",
  );
  const dir = path.join(
    fs.mkdtempSync(path.join(os.tmpdir(), "corra-install-sh-")),
    "my $5 home",
  );
  const { installDir, tar, sumsFor } = makeReleaseFixture(dir);
  const asset = ASSET;
  const nextVersion = "v0.13.0";
  const release: FakeRelease = {
    version: nextVersion,
    sums: sumsFor(asset, "2026.12.04-090000-0000000"),
    sig: null,
    tar,
  };
  const server = await serveRelease(release);
  const run = () =>
    new Promise<{ code: number | null; out: string }>((resolve) => {
      const child = spawn("bash", [script], {
        env: {
          PATH: process.env.PATH,
          HOME: dir,
          XDG_DATA_HOME: path.join(dir, "data"),
          CORRA_DESKTOP_DIR: installDir,
          CORRA_BIN_DIR: path.join(dir, "bin"),
          CORRA_RELEASES: server.url,
          NO_COLOR: "1",
        },
        stdio: ["ignore", "pipe", "pipe"],
      });
      let out = "";
      child.stdout.on("data", (d) => (out += d));
      child.stderr.on("data", (d) => (out += d));
      child.on("close", (code) => resolve({ code, out }));
    });

  try {
    const refused = async () => {
      const { code, out } = await run();
      assert.notEqual(code, 0, out);
      assert.equal(
        fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
        "old-build",
        out,
      );
    };
    for (const wrong of [
      {},
      { sums: sumsFor(asset, null) },
      {
        sums: Buffer.from(
          sumsFor(asset, nextVersion)
            .toString()
            .replace(sha256(RUNNER), sha256("another runner")),
        ),
      },
      { version: ".." },
    ]) {
      Object.assign(release, wrong);
      await refused();
    }

    Object.assign(release, {
      version: nextVersion,
      sums: sumsFor(asset, nextVersion),
    });
    const ok = await run();
    assert.equal(ok.code, 0, ok.out);
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "new-build",
    );
    assert.equal(
      fs.readFileSync(path.join(installDir, "VERSION"), "utf8"),
      `${nextVersion}\n`,
    );
    assert.deepEqual(
      fs.readFileSync(path.join(dir, "bin", "corra-runner")),
      RUNNER,
    );
    const entry = path.join(dir, "data", "applications");
    assert.match(
      fs.readFileSync(path.join(entry, "corra-desktop.desktop"), "utf8"),
      /^Exec="\/[^"$]*\/my \\\\\$5 home\/bin\/corra-desktop" %u$/m,
    );
    assert.match(
      fs.readFileSync(path.join(dir, "bin", "corra-desktop"), "utf8"),
      /^exec \/\S*\/my\\ \\\$5\\ home\/desktop\/corra-desktop "\$@"$/m,
    );
  } finally {
    await server.close();
    fs.rmSync(path.dirname(dir), { recursive: true, force: true });
  }
});

test("a computer with a corra-runner too old to name its uploads answers instead of throwing", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-old-"));
  const opts = {
    webDir: () => home,
    activeHubUrl: () => null,
    localDirs: () => ({}),
  };
  try {
    const sent = await handleCorraAppRequest(
      new Request(
        `${CORRA_APP_ORIGIN}/local-upload/0192f3a4-5b6c-7d8e-9f01-23456789abcd?name=a.png`,
        { method: "POST", body: "x" },
      ),
      opts,
    );
    assert.equal(sent.status, 503);
    const shown = await handleCorraAppRequest(
      new Request(
        `${CORRA_APP_ORIGIN}${blobSrc("ab".repeat(32), "image/png")}`,
      ),
      opts,
    );
    assert.equal(shown.status, 503);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an upload reaches the hub while the file is still being read, and one cut short never looks whole", async () => {
  type Heard = { bytes: number; whole: boolean };
  const heard: Heard[] = [];
  let changed = () => {};
  const until = (is: () => boolean) =>
    new Promise<void>((done) => {
      changed = () => is() && done();
      changed();
    });
  const hub = http.createServer((req, res) => {
    const mine: Heard = { bytes: 0, whole: false };
    heard.push(mine);
    req.on("data", (part: Buffer) => {
      mine.bytes += part.length;
      changed();
    });
    req.on("end", () => {
      mine.whole = true;
      res.end("{}");
      changed();
    });
    req.on("error", () => changed());
  });
  await new Promise<void>((up) => hub.listen(0, "127.0.0.1", up));
  const { port } = hub.address() as net.AddressInfo;
  const upload = (size: number) => {
    let file!: ReadableStreamDefaultController<Uint8Array>;
    const body = new ReadableStream<Uint8Array>({
      start: (c) => void (file = c),
    });
    const init: RequestInit & { duplex: "half" } = {
      method: "POST",
      body,
      duplex: "half",
      headers: { "x-corra-size": String(size) },
    };
    const answer = handleCorraAppRequest(
      new Request(`${CORRA_APP_ORIGIN}/upload/t1?name=a.bin`, init),
      {
        webDir: () => os.tmpdir(),
        activeHubUrl: () => `http://127.0.0.1:${port}`,
      },
    );
    return { file, answer };
  };
  try {
    const whole = upload(8);
    whole.file.enqueue(new Uint8Array(4));
    await until(() => heard[0]?.bytes === 4);
    whole.file.enqueue(new Uint8Array(4));
    whole.file.close();
    assert.equal((await whole.answer).status, 200);
    assert.deepEqual(heard[0], { bytes: 8, whole: true });

    const cut = upload(8);
    cut.file.enqueue(new Uint8Array(4));
    await until(() => heard[1]?.bytes === 4);
    cut.file.close();
    assert.equal((await cut.answer).status, 504);
    assert.equal(heard[1].whole, false);
  } finally {
    hub.closeAllConnections();
    hub.close();
  }
});

test("pictures are kept on disk until someone signs out", async () => {
  const asked: string[] = [];
  let kept = true;
  const from = (who: string) => async (url: string | URL | Request) => {
    asked.push(`${who} ${new URL(String(url)).pathname}`);
    return new Response("ok");
  };
  const opts = {
    webDir: () => "/nowhere",
    activeHubUrl: () => "http://hub.example",
    fetchImpl: from("plain") as typeof fetch,
    pictures: {
      fetch: from("cached") as typeof fetch,
      forget: async () => {
        kept = false;
      },
    },
  };
  const go = (at: string, method = "GET") =>
    handleCorraAppRequest(
      new Request(`corra-app://app${at}`, { method }),
      opts,
    );
  await go(`/blob/${"a".repeat(64)}`);
  await go("/media/t?path=shot.png");
  await go("/download/x");
  assert.equal(kept, true);
  await go("/auth/logout", "POST");
  assert.equal(kept, false);
  assert.deepEqual(asked, [
    `cached /blob/${"a".repeat(64)}`,
    "cached /media/t",
    "plain /download/x",
    "plain /auth/logout",
  ]);
});
