import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { ConfigStore } from "../src/main/config.ts";
import { ensureRunner } from "../src/main/runner.ts";
import { makeTestReleaseKeys, sha256 } from "./release.ts";

const DESKTOP = "2026.12.16-062501-9ba628a";
const OLDER = "2026.12.10-142040-11597b3";

function oldRunnerScript(): string {
  return [
    "#!/bin/bash",
    'if [[ "$1" == --version ]]; then echo "corra-runner 0.1.0"; exit 0; fi',
    "echo \"error: unexpected argument '$1' found\" >&2",
    "echo >&2",
    "echo \"For more information, try '--help'.\" >&2",
    "exit 2",
  ].join("\n");
}

function runnerScript(version: string, home: string): string {
  return [
    "#!/bin/bash",
    'case "$1" in',
    `  --version) echo "corra-runner ${version}" ;;`,
    `  paths) echo '{"socket":"${home}/s.sock","db":"${home}/local.db","token":"${home}/.config/corra/token","unit":"${home}/u","uploads":"${home}/up","blobs":"${home}/b"}' ;;`,
    "  *) exit 2 ;;",
    "esac",
  ].join("\n");
}

async function withRelease(
  served: (home: string) => string,
  body: (ctx: {
    home: string;
    bin: string;
    releasesUrl: string;
    pubKeyJson: string;
    requests: string[];
  }) => Promise<void>,
): Promise<void> {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-rc-"));
  const signed = runnerScript(DESKTOP, home);
  const sums = Buffer.from(
    `${sha256(signed)}  corra-runner\n${sha256(`${DESKTOP}\n`)}  VERSION\n`,
  );
  const { pubKeyJson, sign } = makeTestReleaseKeys();
  const files: Record<string, string | Buffer> = {
    SHA256SUMS: sums,
    "SHA256SUMS.sig": sign(sums),
    "corra-runner": served(home),
  };
  const requests: string[] = [];
  const server = http.createServer((req, res) => {
    requests.push(req.url ?? "");
    const prefix = `/download/${DESKTOP}/`;
    const file = req.url?.startsWith(prefix)
      ? files[req.url.slice(prefix.length)]
      : undefined;
    res.writeHead(file === undefined ? 404 : 200);
    res.end(file);
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const { port } = server.address() as AddressInfo;
  const bin = path.join(home, ".local", "bin", "corra-runner");
  fs.mkdirSync(path.dirname(bin), { recursive: true });
  try {
    await body({
      home,
      bin,
      releasesUrl: `http://127.0.0.1:${port}`,
      pubKeyJson,
      requests,
    });
  } finally {
    server.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
}

const check = (ctx: {
  home: string;
  releasesUrl: string;
  pubKeyJson: string;
}) =>
  ensureRunner({
    version: DESKTOP,
    releasesUrl: ctx.releasesUrl,
    pubKeyJson: ctx.pubKeyJson,
    env: { PATH: process.env.PATH },
    home: ctx.home,
  });

test("a runner too old to answer Desktop is replaced by the signed one from Desktop's release", async () => {
  await withRelease(
    (home) => runnerScript(DESKTOP, home),
    async (ctx) => {
      fs.writeFileSync(ctx.bin, oldRunnerScript(), { mode: 0o755 });
      assert.deepEqual(await check(ctx), {
        kind: "installed",
        path: ctx.bin,
      });
      assert.equal(
        fs.readFileSync(ctx.bin, "utf8"),
        runnerScript(DESKTOP, ctx.home),
      );
      assert.equal(fs.statSync(ctx.bin).mode & 0o777, 0o755);
      assert.deepEqual(fs.readdirSync(path.dirname(ctx.bin)), ["corra-runner"]);
      assert.deepEqual(await check(ctx), { kind: "kept", reason: "current" });
    },
  );
});

test("a runner download that doesn't match the signed checksums is refused and the old runner stays", async () => {
  await withRelease(
    (home) => runnerScript(DESKTOP, home) + "\necho tampered\n",
    async (ctx) => {
      fs.writeFileSync(ctx.bin, oldRunnerScript(), { mode: 0o755 });
      const res = await check(ctx);
      assert.equal(res.kind, "failed");
      assert.match(
        res.kind === "failed" ? res.error : "",
        /^Couldn't install corra-runner 2026\.12\.16-062501-9ba628a: SHA-256 mismatch for corra-runner$/,
      );
      assert.equal(fs.readFileSync(ctx.bin, "utf8"), oldRunnerScript());
      assert.deepEqual(fs.readdirSync(path.dirname(ctx.bin)), ["corra-runner"]);
    },
  );
});

test("a paired runner on another version is left for the hub to update", async () => {
  await withRelease(
    (home) => runnerScript(DESKTOP, home),
    async (ctx) => {
      const paired = runnerScript(OLDER, ctx.home);
      fs.writeFileSync(ctx.bin, paired, { mode: 0o755 });
      fs.mkdirSync(path.join(ctx.home, ".config", "corra"), {
        recursive: true,
      });
      fs.writeFileSync(path.join(ctx.home, ".config", "corra", "token"), "t");
      assert.deepEqual(await check(ctx), { kind: "kept", reason: "paired" });
      assert.equal(fs.readFileSync(ctx.bin, "utf8"), paired);
      assert.deepEqual(ctx.requests, []);
    },
  );
});

test("Desktop pairs itself with each hub once, across restarts, and tries again next launch after a failure", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "corra-desktop-cfg-"));
  try {
    const store = new ConfigStore(dir);
    const work = store.addHub({ name: "Work", url: "https://work.test" });
    const home = store.addHub({ name: "Home", url: "https://home.test" });
    assert.equal(store.claimAutoPair(work.id), true);
    assert.equal(store.claimAutoPair(work.id), false);
    assert.equal(store.claimAutoPair("not-a-hub"), false);

    const relaunched = new ConfigStore(dir);
    assert.equal(relaunched.claimAutoPair(work.id), false);
    assert.equal(relaunched.claimAutoPair(home.id), true);
    relaunched.autoPairFailed(home.id);
    assert.equal(relaunched.claimAutoPair(home.id), false);

    assert.equal(new ConfigStore(dir).claimAutoPair(home.id), true);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
