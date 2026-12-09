import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  ConfigStore,
  SecretBox,
  hubPartition,
  normalizeHubUrl,
} from "../src/main/config.ts";
import { LocalSocketClient } from "../src/main/localSocket.ts";
import {
  CORRA_APP_ORIGIN,
  handleCorraAppRequest,
  resolveStartTarget,
  resolveStaticAsset,
} from "../src/main/protocol.ts";
import {
  offlineRunnerPids,
  pairThisComputer,
  renderLaunchdPlist,
  renderSystemdUnit,
  startLocalRunner,
  stopOfflineRunners,
} from "../src/main/service.ts";
import {
  DesktopUpdater,
  assetName,
  compareUrl,
  isNewer,
  relaunchOptions,
  supportsMlDsa87,
  validVersion,
  verifyReleaseSignature,
  verifySha256Sums,
} from "../src/main/updater.ts";
import {
  applyChromiumFlags,
  parseCliTrigger,
  parseCorraUrl,
} from "../src/main/wayland.ts";
import { zoomAfter } from "../src/main/zoom.ts";

function fakeCommandLine(given: Record<string, string> = {}) {
  const switches = new Map(Object.entries(given));
  return {
    switches,
    appendSwitch: (k: string, v?: string) => void switches.set(k, v ?? ""),
    getSwitchValue: (k: string) => switches.get(k) ?? "",
  };
}

function sha256(data: string | Buffer): string {
  return crypto.createHash("sha256").update(data).digest("hex");
}

function makeTestReleaseKeys() {
  const ec = crypto.generateKeyPairSync("ec", { namedCurve: "secp384r1" });
  const ecSpki = ec.publicKey.export({ type: "spki", format: "der" });
  const p384Raw = ecSpki.subarray(ecSpki.length - 97);

  let mldsaRaw: Buffer;
  let signPq: (payload: Buffer) => Buffer;
  if (supportsMlDsa87()) {
    const pq = crypto.generateKeyPairSync("ml-dsa-87" as never);
    const pqSpki = pq.publicKey.export({ type: "spki", format: "der" });
    mldsaRaw = pqSpki.subarray(pqSpki.length - 2592);
    signPq = (payload) => crypto.sign(null, payload, pq.privateKey);
  } else {
    mldsaRaw = Buffer.alloc(2592, 7);
    signPq = () => Buffer.alloc(4627, 9);
  }

  const pubKeyJson = JSON.stringify({
    version: 1,
    mldsa87: mldsaRaw.toString("base64"),
    p384: p384Raw.toString("base64"),
  });

  const sign = (sumsBytes: Buffer): Buffer => {
    const payload = Buffer.concat([
      Buffer.from("corra-release-v1\n", "utf8"),
      sumsBytes,
    ]);
    const p384Sig = crypto.sign("sha384", payload, ec.privateKey);
    const pqSig = signPq(payload);
    return Buffer.from(
      JSON.stringify({
        version: 1,
        mldsa87: pqSig.toString("base64"),
        p384: p384Sig.toString("base64"),
      }),
      "utf8",
    );
  };

  return { pubKeyJson, sign };
}

test("chromium flags add wayland and autoscroll without dropping switches given on the command line, and cli triggers parse", () => {
  const linux = fakeCommandLine({
    "enable-blink-features": "CSSSomething",
    "enable-features": "VaapiVideoDecoder",
    "ozone-platform-hint": "x11",
  });
  applyChromiumFlags(linux, "linux");
  assert.equal(
    linux.switches.get("enable-blink-features"),
    "CSSSomething,MiddleClickAutoscroll",
  );
  assert.equal(
    linux.switches.get("enable-features"),
    "VaapiVideoDecoder,WaylandWindowDecorations,UseOzonePlatform",
  );
  assert.equal(linux.switches.get("ozone-platform-hint"), "x11");

  const mac = fakeCommandLine();
  applyChromiumFlags(mac, "darwin");
  assert.deepEqual(Object.fromEntries(mac.switches), {
    "enable-blink-features": "MiddleClickAutoscroll",
  });

  assert.deepEqual(parseCliTrigger(["corra-desktop", "--toggle"]), {
    kind: "toggle",
  });
  assert.deepEqual(parseCliTrigger(["corra-desktop", "--new-thread"]), {
    kind: "navigate",
    hash: "#/new",
  });
  assert.deepEqual(parseCliTrigger(["corra-desktop", "--focus-waiting"]), {
    kind: "focus_waiting",
  });
  assert.deepEqual(parseCliTrigger(["corra-desktop", "--thread", "abc-123"]), {
    kind: "navigate",
    hash: "#/t/abc-123",
  });
  assert.deepEqual(parseCorraUrl("corra://t/thread-9"), {
    kind: "navigate",
    hash: "#/t/thread-9",
  });
});

test("a corra://pair link only focuses the window and never pairs", () => {
  const link = "corra://pair?hub=https%3A%2F%2Fevil.test&code=ABCD1234";
  assert.deepEqual(parseCorraUrl(link), { kind: "focus" });
  assert.deepEqual(parseCliTrigger(["corra-desktop", link]), {
    kind: "focus",
  });
  assert.deepEqual(parseCorraUrl("corra://settings"), {
    kind: "navigate",
    hash: "#/settings",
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

    const secrets = path.join(dir, "secrets.json");
    fs.writeFileSync(secrets, "[]");
    const box = new SecretBox(dir);
    box.set("hub-token:a", "t1");
    assert.equal(fs.readFileSync(`${secrets}.unreadable`, "utf8"), "[]");
    assert.equal(new SecretBox(dir).get("hub-token:a"), "t1");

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

test("config store manages multiple hubs with isolated partitions and secret box falls back cleanly", () => {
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
      fs.writeFileSync(
        path.join(older, "config.json"),
        JSON.stringify({ hubs: [], zoomLevel: 40 }),
      );
      assert.equal(new ConfigStore(older).get().zoomLevel, 3);
    } finally {
      fs.rmSync(older, { recursive: true, force: true });
    }

    assert.equal(
      normalizeHubUrl("my-hub.example.test/"),
      "https://my-hub.example.test",
    );
    assert.equal(normalizeHubUrl("localhost:7830"), "http://localhost:7830");
    assert.equal(normalizeHubUrl("127.0.0.1:7831/"), "http://127.0.0.1:7831");
    assert.throws(() => normalizeHubUrl("ftp://invalid.test"));

    const encryptedBox = new SecretBox(dir, {
      isEncryptionAvailable: () => true,
      encryptString: (s) => Buffer.from(`enc:${s}`, "utf8"),
      decryptString: (b) => b.toString("utf8").replace(/^enc:/, ""),
    });
    assert.equal(encryptedBox.usingKeyring(), true);
    assert.deepEqual(encryptedBox.set("tok", "super-secret"), {
      encrypted: true,
    });
    assert.equal(encryptedBox.get("tok"), "super-secret");
    assert.equal(fs.statSync(encryptedBox.filePath).mode & 0o777, 0o600);

    const fallbackBox = new SecretBox(dir, {
      isEncryptionAvailable: () => false,
      encryptString: () => {
        throw new Error("no keyring");
      },
      decryptString: () => {
        throw new Error("no keyring");
      },
    });
    assert.equal(fallbackBox.usingKeyring(), false);
    assert.deepEqual(fallbackBox.set("plain", "value-123"), {
      encrypted: false,
    });
    assert.equal(fallbackBox.get("plain"), "value-123");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("corra-app protocol serves bundled UI safely and proxies hub auth requests", async () => {
  assert.equal(resolveStartTarget({}), `${CORRA_APP_ORIGIN}/`);
  assert.equal(
    resolveStartTarget({ hash: "#/t/abc" }),
    `${CORRA_APP_ORIGIN}/#/t/abc`,
  );
  assert.equal(
    resolveStartTarget({ devUrl: "http://127.0.0.1:5173/", hash: "#/new" }),
    "http://127.0.0.1:5173/#/new",
  );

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
  client.start();
  try {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error("did not receive snapshot")),
        3000,
      );
      const check = () => {
        if (client.connected && client.lastSnapshot) {
          clearTimeout(timer);
          resolve();
        } else {
          setTimeout(check, 20);
        }
      };
      check();
    });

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
  client.start();
  try {
    for (let i = 0; i < 150 && !client.connected; i++) {
      await new Promise((r) => setTimeout(r, 20));
    }
    const started = Date.now();
    await assert.rejects(
      () => client.call({ op: "new_op" }),
      /unknown variant `new_op`/,
    );
    assert.ok(Date.now() - started < 2000, "the call waited for its timeout");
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
  client.start();
  try {
    for (let i = 0; i < 150 && !client.lastSnapshot; i++) {
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.deepEqual(client.lastSnapshot?.threads, []);
    threads.push({ id: "t1" });
    const snap = await client.snapshot();
    assert.deepEqual(snap?.threads, [{ id: "t1" }]);
  } finally {
    client.stop();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("service unit generators and one-click computer pairing write decoupled runner config", async () => {
  const unit = renderSystemdUnit({
    runnerBinary: "/usr/local/bin/corra-runner",
    hubUrl: "https://hub.example.test",
    tokenFile: "/home/user/.config/corra/token",
    socketPath: "/home/user/.corra/local.sock",
  });
  assert.ok(unit.includes("Restart=always"));
  assert.ok(unit.includes("KillMode=process"));
  assert.ok(unit.includes("--local-socket /home/user/.corra/local.sock"));

  const plist = renderLaunchdPlist({
    runnerBinary: "/usr/local/bin/corra-runner",
    hubUrl: "https://hub.example.test",
    tokenFile: "/Users/user/.config/corra/token",
    socketPath: "/Users/user/.corra/local.sock",
  });
  assert.ok(plist.includes("<key>KeepAlive</key>"));
  assert.ok(plist.includes("<string>--local-socket</string>"));

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-pair-"));
  try {
    const tokenFile = path.join(dir, "token");
    const calls: string[] = [];
    const fakeFetch: typeof fetch = async (input) => {
      const url = String(input);
      calls.push(url);
      if (url.endsWith("/auth/pair/machine")) {
        return new Response(
          JSON.stringify({
            code: "WXYZ2345",
            expires_in: 600,
            hub_url: "https://hub.example.test",
          }),
          {
            status: 200,
            headers: { "content-type": "application/json" },
          },
        );
      }
      if (url.endsWith("/pair/machine")) {
        return new Response(
          JSON.stringify({
            machine_id: "00000000-0000-4000-8000-000000000001",
            name: "devbox",
            token: "cm_test_secret_token",
            hub_url: "https://hub.example.test",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("not found", { status: 404 });
    };

    const res = await pairThisComputer(
      {
        hubUrl: "https://hub.example.test",
        sessionToken: "cs_sess",
        name: "devbox",
      },
      { tokenFile, installService: false, fetchImpl: fakeFetch },
    );
    assert.equal(res.machineId, "00000000-0000-4000-8000-000000000001");
    assert.equal(res.name, "devbox");
    assert.equal(fs.readFileSync(tokenFile, "utf8"), "cm_test_secret_token");
    assert.equal(fs.statSync(tokenFile).mode & 0o777, 0o600);
    assert.deepEqual(calls, [
      "https://hub.example.test/auth/pair/machine",
      "https://hub.example.test/pair/machine",
    ]);

    const fakeBin = path.join(dir, "corra-runner");
    const marker = path.join(dir, "args.txt");
    fs.writeFileSync(
      fakeBin,
      `#!/usr/bin/env bash\nprintf '%s\\n' "$@" > "${marker}"\n`,
      { mode: 0o755 },
    );
    const sockPath = path.join(dir, "run", "local.sock");
    await startLocalRunner(sockPath, {
      runnerBinary: fakeBin,
      platform: "linux",
      home: dir,
    });
    const deadline = Date.now() + 2000;
    while (!fs.existsSync(marker) && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 25));
    }
    assert.equal(
      fs.readFileSync(marker, "utf8").trim(),
      `--local-socket\n${sockPath}`,
    );
    await assert.rejects(
      () =>
        startLocalRunner(sockPath, {
          runnerBinary: path.join(dir, "missing-runner"),
          platform: "linux",
          home: dir,
        }),
      /corra-runner not found/,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("pairing finds the offline runners on this socket and leaves hub runners alone", () => {
  const sock = "/home/user/.corra/local.sock";
  const ps = [
    "      1 /sbin/init",
    "  67041 /home/user/.local/bin/corra-runner --local-socket /home/user/.corra/local.sock",
    "  67042 /home/user/.local/bin/corra-runner --local-socket /home/user/.corra/local.sock",
    "  70001 /home/user/.local/bin/corra-runner --hub https://hub.example.test --token-file /home/user/.config/corra/token --local-socket /home/user/.corra/local.sock",
    "  70002 /usr/local/bin/corra-runner --local-socket=/home/user/.corra/local.sock",
    "  70003 /home/user/.local/bin/corra-runner --local-socket /tmp/other.sock",
    "  70004 grep corra-runner --local-socket /home/user/.corra/local.sock",
    "  70005 /home/user/.local/bin/corra-runner --local-socket /home/user/.corra/local.sock.bak",
    "",
  ].join("\n");
  assert.deepEqual(offlineRunnerPids(ps, sock), [67041, 67042, 70002]);
  assert.deepEqual(
    offlineRunnerPids(
      "  4242 /Users/a b/bin/corra-runner --local-socket /Users/a b/.corra/local.sock\n",
      "/Users/a b/.corra/local.sock",
    ),
    [4242],
  );
});

test("pairing stops a running offline runner before the hub runner starts", async () => {
  const child = spawn("sleep", ["30"], { stdio: "ignore" });
  const exited = new Promise<NodeJS.Signals | null>((resolve) =>
    child.once("exit", (_code, signal) => resolve(signal)),
  );
  const sock = "/tmp/corra-test/local.sock";
  const stopped = await stopOfflineRunners(sock, {
    listProcesses: async () =>
      `  ${child.pid} /opt/corra-runner --local-socket ${sock}\n`,
  });
  assert.deepEqual(stopped, [child.pid]);
  assert.equal(await exited, "SIGTERM");
});

test("pairing refuses before using the code when corra-runner is missing", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-pair-"));
  try {
    const calls: string[] = [];
    const fakeFetch: typeof fetch = async (input) => {
      calls.push(String(input));
      return new Response("{}", { status: 500 });
    };
    await assert.rejects(
      () =>
        pairThisComputer(
          {
            hubUrl: "https://hub.example.test",
            code: "WXYZ2345",
            runnerBinary: path.join(dir, "missing-runner"),
          },
          { tokenFile: path.join(dir, "token"), fetchImpl: fakeFetch },
        ),
      /corra-runner not found/,
    );
    assert.deepEqual(calls, []);
    assert.equal(fs.existsSync(path.join(dir, "token")), false);
  } finally {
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

  assert.throws(
    () =>
      verifyReleaseSignature(
        pubKeyJson,
        Buffer.concat([sums, Buffer.from(" ", "utf8")]),
        sig,
      ),
    /signature check failed/,
  );

  const parsedSig = JSON.parse(sig.toString("utf8")) as {
    version: number;
    p384: string;
    mldsa87: string;
  };
  const badP384 = Buffer.from(parsedSig.p384, "base64");
  badP384[badP384.length - 1] ^= 0xff;
  assert.throws(
    () =>
      verifyReleaseSignature(
        pubKeyJson,
        sums,
        Buffer.from(
          JSON.stringify({ ...parsedSig, p384: badP384.toString("base64") }),
        ),
      ),
    /P-384/,
  );

  if (supportsMlDsa87()) {
    const badPq = Buffer.from(parsedSig.mldsa87, "base64");
    badPq[10] ^= 0xff;
    assert.throws(
      () =>
        verifyReleaseSignature(
          pubKeyJson,
          sums,
          Buffer.from(
            JSON.stringify({ ...parsedSig, mldsa87: badPq.toString("base64") }),
          ),
        ),
      /ML-DSA-87/,
    );
  }

  const other = makeTestReleaseKeys();
  assert.throws(
    () => verifyReleaseSignature(other.pubKeyJson, sums, sig),
    /signature check failed/,
  );
});

test("desktop updater checks, verifies signed tarball, swaps atomically, and rejects tampered downloads", async () => {
  assert.equal(validVersion("2026.12.06-120000-abcdef1"), true);
  assert.equal(validVersion("../evil"), false);
  assert.equal(
    isNewer("2026.12.06-120000-abcdef1", "2026.12.05-120000-1234567"),
    true,
  );
  assert.equal(
    isNewer("2026.12.05-120000-1234567", "2026.12.06-120000-abcdef1"),
    false,
  );
  assert.equal(isNewer("nightly", "2026.12.05-120000-1234567"), false);
  assert.equal(
    isNewer("2026.12.1-120000-abcdef1", "2026.11.30-120000-1234567"),
    false,
  );
  assert.equal(isNewer("2026.12.06-120000-abcdef1", "dev"), true);
  assert.equal(
    compareUrl("2026.12.05-120000-1234567", "2026.12.06-120000-abcdef1"),
    "https://github.com/hrayki/corra/compare/1234567...abcdef1",
  );
  assert.equal(assetName("linux", "x64"), "corra-desktop-linux-x64.tar.gz");
  assert.equal(
    assetName("darwin", "arm64"),
    "corra-desktop-darwin-arm64.tar.gz",
  );

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-upd-"));
  const installDir = path.join(dir, "desktop");
  const payloadDir = path.join(dir, "payload");
  const tarPath = path.join(dir, "corra-desktop-linux-x64.tar.gz");

  fs.mkdirSync(installDir, { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "VERSION"),
    "2026.12.05-100000-1111111\n",
  );
  fs.writeFileSync(path.join(installDir, "marker.txt"), "old-build");

  fs.mkdirSync(payloadDir, { recursive: true });
  fs.writeFileSync(path.join(payloadDir, "marker.txt"), "new-build");
  execFileSync("tar", ["-czf", tarPath, "-C", payloadDir, "."]);

  const tarBytes = fs.readFileSync(tarPath);
  const tarSha = crypto.createHash("sha256").update(tarBytes).digest("hex");
  const nextVersion = "2026.12.06-120000-2222222";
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
      platform: "linux",
      arch: "x64",
      onRelaunch: () => {
        relaunched++;
      },
    });

    const checked = await updater.check();
    assert.equal(checked.status, "available");
    assert.equal(checked.availableVersion, nextVersion);
    assert.equal(
      checked.changesUrl,
      "https://github.com/hrayki/corra/compare/1111111...2222222",
    );

    tamperTar = true;
    const failed = await updater.install();
    assert.equal(failed.status, "error");
    assert.match(failed.error ?? "", /SHA-256 mismatch/);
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
      `${sha256(tar)}  ${asset}\n` +
        (versionLine === null
          ? ""
          : `${sha256(`${versionLine}\n`)}  VERSION\n`),
      "utf8",
    );
  return { installDir, tar, sumsFor };
}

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
      platform: "linux",
      arch: "x64",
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
    assert.equal(unsigned.status, "error");
    assert.match(unsigned.error ?? "", /SHA256SUMS\.sig \(404\)/);
    untouched();

    release.sums = sumsFor(asset, "2026.12.04-090000-0000000");
    release.sig = sign(release.sums);
    const otherVersion = await updater().install();
    assert.equal(otherVersion.status, "error");
    assert.match(otherVersion.error ?? "", /SHA-256 mismatch for VERSION/);
    untouched();

    release.sums = sumsFor(asset, null);
    release.sig = sign(release.sums);
    const noVersion = await updater().install();
    assert.equal(noVersion.status, "error");
    assert.match(noVersion.error ?? "", /VERSION is not listed/);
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
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-install-sh-"));
  const { installDir, tar, sumsFor } = makeReleaseFixture(dir);
  const asset = assetName(process.platform, process.arch);
  const nextVersion = "2026.12.06-120000-2222222";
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
          CORRA_RELEASES_URL: server.url,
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
    const mismatched = await run();
    assert.notEqual(mismatched.code, 0, mismatched.out);
    assert.match(mismatched.out, /Checksum mismatch for VERSION/);
    assert.equal(
      fs.readFileSync(path.join(installDir, "marker.txt"), "utf8"),
      "old-build",
    );

    release.sums = sumsFor(asset, null);
    const unlisted = await run();
    assert.notEqual(unlisted.code, 0, unlisted.out);
    assert.match(unlisted.out, /Missing checksum for VERSION/);

    release.version = "..";
    const odd = await run();
    assert.notEqual(odd.code, 0, odd.out);
    assert.match(odd.out, /Unexpected release version/);

    release.version = nextVersion;
    release.sums = sumsFor(asset, nextVersion);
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
  } finally {
    await server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("zoom keys step, clamp and reset with Ctrl, or Cmd on macOS, and leave other keys alone", () => {
  const key = (
    key: string,
    code: string,
    mods: { control?: boolean; meta?: boolean; alt?: boolean } = {
      control: true,
    },
    type = "keyDown",
  ) => ({
    type,
    key,
    code,
    control: !!mods.control,
    meta: !!mods.meta,
    alt: !!mods.alt,
  });
  assert.equal(zoomAfter(key("=", "Equal"), 0, "linux"), 0.5);
  assert.equal(zoomAfter(key("+", "Equal"), 0, "linux"), 0.5);
  assert.equal(zoomAfter(key("+", "NumpadAdd"), 2.5, "linux"), 3);
  assert.equal(zoomAfter(key("=", "Equal"), 3, "linux"), 3);
  assert.equal(zoomAfter(key("-", "Minus"), 0, "win32"), -0.5);
  assert.equal(zoomAfter(key("-", "NumpadSubtract"), -3, "linux"), -3);
  assert.equal(zoomAfter(key("0", "Digit0"), 2, "linux"), 0);
  assert.equal(zoomAfter(key("0", "Numpad0"), -1, "linux"), 0);
  assert.equal(zoomAfter(key("=", "Equal", { meta: true }), 0, "darwin"), 0.5);
  assert.equal(zoomAfter(key("=", "Equal"), 0, "darwin"), null);
  assert.equal(zoomAfter(key("=", "Equal", { meta: true }), 0, "linux"), null);
  assert.equal(zoomAfter(key("-", "Minus", {}), 0, "linux"), null);
  assert.equal(
    zoomAfter(key("-", "Minus", { control: true, alt: true }), 0, "linux"),
    null,
  );
  assert.equal(
    zoomAfter(key("=", "Equal", { control: true }, "keyUp"), 0, "linux"),
    null,
  );
  assert.equal(zoomAfter(key("1", "Digit1"), 0, "linux"), null);
});
