import { execFile } from "node:child_process";
import crypto from "node:crypto";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { ReadableStream } from "node:stream/web";
import { promisify } from "node:util";
import type { UpdateState, UpdateStatus } from "../shared/bridge.ts";

const execFileAsync = promisify(execFile);

export const DEFAULT_RELEASES_URL = "https://github.com/hrayki/corra/releases";

export const DEFAULT_REPO_URL = "https://github.com/hrayki/corra";

export const BUILT_IN_PUBKEY =
  '{"version":1,"mldsa87":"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","p384":"BDF/dCxWYkydnTd3BlLdVVCs3cvYHnmxqqiIKJno9rMBQeH2Hq38BngmQK5SPbsqllyW32lz6wEeobiBw7NZDr57ruYeEeoO7U1QBE6Qr/kKh79RA7Dyf5FcIuOrMOeXJQ=="}';

const SIGN_DOMAIN = Buffer.from("corra-release-v1\n", "utf8");
const P384_SPKI_PREFIX = Buffer.from(
  "3076301006072a8648ce3d020106052b81040022036200",
  "hex",
);
const MLDSA87_SPKI_PREFIX = Buffer.from(
  "30820a32300b060960864801650304031303820a2100",
  "hex",
);

export function validVersion(v: string): boolean {
  return /^[a-zA-Z0-9][a-zA-Z0-9._+-]{0,63}$/.test(v);
}

type Semver = { core: [string, string, string]; pre: string[] };

function validIdentifiers(s: string): boolean {
  return s.split(".").every((id) => /^[0-9A-Za-z-]+$/.test(id));
}

function numericId(s: string): boolean {
  return /^(0|[1-9][0-9]*)$/.test(s);
}

function parseSemver(v: string): Semver | null {
  if (!v.startsWith("v")) return null;
  let rest = v.slice(1);
  const plus = rest.indexOf("+");
  if (plus !== -1) {
    if (!validIdentifiers(rest.slice(plus + 1))) return null;
    rest = rest.slice(0, plus);
  }
  let pre: string[] = [];
  const dash = rest.indexOf("-");
  if (dash !== -1) {
    const raw = rest.slice(dash + 1);
    if (!validIdentifiers(raw)) return null;
    pre = raw.split(".");
    if (pre.some((id) => /^[0-9]+$/.test(id) && !numericId(id))) return null;
    rest = rest.slice(0, dash);
  }
  const parts = rest.split(".");
  if (parts.length !== 3 || !parts.every(numericId)) return null;
  const [major, minor, patch] = parts;
  if (!major || !minor || !patch) return null;
  return { core: [major, minor, patch], pre };
}

function numericCmp(a: string, b: string): number {
  if (a.length !== b.length) return a.length - b.length;
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareSemver(a: Semver, b: Semver): number {
  for (let i = 0; i < 3; i++) {
    const order = numericCmp(a.core[i], b.core[i]);
    if (order !== 0) return order;
  }
  if (a.pre.length === 0 || b.pre.length === 0) {
    return a.pre.length === b.pre.length ? 0 : a.pre.length === 0 ? 1 : -1;
  }
  const shared = Math.min(a.pre.length, b.pre.length);
  for (let i = 0; i < shared; i++) {
    const x = a.pre[i];
    const y = b.pre[i];
    const xn = /^[0-9]+$/.test(x);
    const yn = /^[0-9]+$/.test(y);
    const order =
      xn && yn
        ? numericCmp(x, y)
        : xn
          ? -1
          : yn
            ? 1
            : x < y
              ? -1
              : x > y
                ? 1
                : 0;
    if (order !== 0) return order;
  }
  return a.pre.length - b.pre.length;
}

function builtAt(version: string): string | null {
  const m = /^(\d{4})\.(\d{2})\.(\d{2})-(\d{6})-[0-9a-f]{7,40}$/.exec(version);
  return m ? m.slice(1).join("") : null;
}

export function isNewer(latest: string, current: string): boolean {
  const latestSemver = parseSemver(latest);
  if (latestSemver !== null) {
    if (current === "dev") return true;
    if (builtAt(current) !== null) return true;
    const currentSemver = parseSemver(current);
    return (
      currentSemver !== null && compareSemver(latestSemver, currentSemver) > 0
    );
  }
  const built = builtAt(latest);
  if (built === null) return false;
  if (current === "dev") return true;
  const now = builtAt(current);
  return now !== null && built > now;
}

function shaFromVersion(v: string): string | null {
  const m = v.match(/-([0-9a-f]{7,40})$/i);
  return m ? m[1] : null;
}

function refFromVersion(v: string): string | null {
  return parseSemver(v) !== null ? v : shaFromVersion(v);
}

export function compareUrl(
  from: string,
  to: string,
  repoUrl: string = DEFAULT_REPO_URL,
): string {
  const base = repoUrl.replace(/\/+$/, "");
  const a = refFromVersion(from);
  const b = refFromVersion(to);
  if (a && b && a !== b) {
    return `${base}/compare/${a}...${b}`;
  }
  return `${base}/releases/tag/${encodeURIComponent(to)}`;
}

export const ASSET = "corra-desktop-linux-x64.tar.gz";
export const WEB_ASSET = "corra-web.tar.gz";
export const SHELL_FILE = "DESKTOP";

export function defaultInstallDir(
  env: NodeJS.ProcessEnv = process.env,
): string {
  if (env.CORRA_DESKTOP_DIR?.trim()) return env.CORRA_DESKTOP_DIR.trim();
  const dataHome =
    env.XDG_DATA_HOME?.trim() || path.join(os.homedir(), ".local", "share");
  return path.join(dataHome, "corra", "desktop");
}

export function readInstalledVersion(installDir: string): string {
  try {
    const raw = fs
      .readFileSync(path.join(installDir, "VERSION"), "utf8")
      .trim();
    if (validVersion(raw)) return raw;
  } catch {}
  return "dev";
}

function readShell(installDir: string): string | null {
  try {
    const id = fs.readFileSync(path.join(installDir, SHELL_FILE), "utf8");
    return id.trim() || null;
  } catch {
    return null;
  }
}

function swapIn(next: string, into: string): void {
  const prev = `${into}.prev`;
  fs.rmSync(prev, { recursive: true, force: true });
  const hadExisting = fs.existsSync(into);
  if (hadExisting) fs.renameSync(into, prev);
  try {
    fs.renameSync(next, into);
  } catch (e) {
    if (hadExisting) fs.renameSync(prev, into);
    throw e;
  }
}

export function relaunchOptions(
  installDir: string,
  argv: readonly string[],
): { execPath?: string; args?: string[] } {
  const launcher = path.join(installDir, "corra-desktop");
  if (!fs.existsSync(launcher)) return {};
  const resolvedDir = path.resolve(installDir);
  const args = argv.slice(1).filter((arg) => path.resolve(arg) !== resolvedDir);
  return { execPath: launcher, args };
}

export function verifySha256Sums(
  sumsText: string,
  filename: string,
  actualHex: string,
): void {
  const want = actualHex.trim().toLowerCase();
  for (const rawLine of sumsText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const m = line.match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (!m) continue;
    const name = m[2].trim();
    if (name === filename || name === `./${filename}`) {
      if (m[1].toLowerCase() !== want) {
        throw new Error(`SHA-256 mismatch for ${filename}`);
      }
      return;
    }
  }
  throw new Error(`${filename} is not listed in SHA256SUMS`);
}

let cachedMlDsaSupport: boolean | null = null;

export function supportsMlDsa87(): boolean {
  if (cachedMlDsaSupport !== null) return cachedMlDsaSupport;
  try {
    const parsed = JSON.parse(BUILT_IN_PUBKEY) as { mldsa87: string };
    const raw = Buffer.from(parsed.mldsa87, "base64");
    crypto.createPublicKey({
      key: Buffer.concat([MLDSA87_SPKI_PREFIX, raw]),
      format: "der",
      type: "spki",
    });
    cachedMlDsaSupport = true;
  } catch {
    cachedMlDsaSupport = false;
  }
  return cachedMlDsaSupport;
}

export function verifyReleaseSignature(
  pubKeyJson: string,
  sumsBytes: Buffer,
  sigBytes: Buffer,
): void {
  let keys: { version?: number; mldsa87?: string; p384?: string };
  let sig: { version?: number; mldsa87?: string; p384?: string };
  try {
    keys = JSON.parse(pubKeyJson) as typeof keys;
  } catch {
    throw new Error("Invalid release public key JSON");
  }
  try {
    sig = JSON.parse(sigBytes.toString("utf8")) as typeof sig;
  } catch {
    throw new Error("Invalid release signature JSON");
  }
  if (keys.version !== 1 || sig.version !== 1) {
    throw new Error("Unsupported release signature format version");
  }
  if (!keys.p384 || !keys.mldsa87 || !sig.p384 || !sig.mldsa87) {
    throw new Error("Incomplete release key or signature");
  }

  const p384Raw = Buffer.from(keys.p384, "base64");
  const mldsaRaw = Buffer.from(keys.mldsa87, "base64");
  const p384Sig = Buffer.from(sig.p384, "base64");
  const mldsaSig = Buffer.from(sig.mldsa87, "base64");

  if (p384Raw.length !== 97) {
    throw new Error("Invalid P-384 public key length");
  }
  if (mldsaRaw.length !== 2592) {
    throw new Error("Invalid ML-DSA-87 public key length");
  }

  const payload = Buffer.concat([SIGN_DOMAIN, sumsBytes]);

  const p384Key = crypto.createPublicKey({
    key: Buffer.concat([P384_SPKI_PREFIX, p384Raw]),
    format: "der",
    type: "spki",
  });
  if (!crypto.verify("sha384", payload, p384Key, p384Sig)) {
    throw new Error("Release P-384 signature check failed");
  }

  if (supportsMlDsa87()) {
    const pqKey = crypto.createPublicKey({
      key: Buffer.concat([MLDSA87_SPKI_PREFIX, mldsaRaw]),
      format: "der",
      type: "spki",
    });
    if (!crypto.verify(null, payload, pqKey, mldsaSig)) {
      throw new Error("Release ML-DSA-87 signature check failed");
    }
  } else if (mldsaSig.length !== 4627) {
    throw new Error("Release ML-DSA-87 signature has invalid length");
  }
}

export async function fetchSignedSums(
  fetchImpl: (url: string) => Promise<Response>,
  base: string,
  version: string,
  pubKeyJson: string,
): Promise<string> {
  const sumsRes = await fetchImpl(`${base}/SHA256SUMS`);
  if (!sumsRes.ok) {
    throw new Error(
      `The release server answered ${sumsRes.status} for SHA256SUMS`,
    );
  }
  const sumsBytes = Buffer.from(await sumsRes.arrayBuffer());
  const sigRes = await fetchImpl(`${base}/SHA256SUMS.sig`);
  if (!sigRes.ok) {
    throw new Error(
      `The release server answered ${sigRes.status} for SHA256SUMS.sig`,
    );
  }
  const sigBytes = Buffer.from(await sigRes.arrayBuffer());
  verifyReleaseSignature(pubKeyJson, sumsBytes, sigBytes);
  const sumsText = sumsBytes.toString("utf8");
  verifySha256Sums(
    sumsText,
    "VERSION",
    crypto.createHash("sha256").update(`${version}\n`).digest("hex"),
  );
  return sumsText;
}

const ARCHIVE = ".corra-desktop-update-";

export function plainProblem(e: unknown): string {
  const { message, code, cause } = e as NodeJS.ErrnoException & {
    cause?: NodeJS.ErrnoException;
  };
  if (code === "ENOSPC") return "This computer's disk is full.";
  if (cause && message === "fetch failed")
    return "The release server didn't answer.";
  return message;
}

const INSTALLING: UpdateStatus[] = ["downloading", "verifying", "restarting"];

export class DesktopUpdater extends EventEmitter {
  private current: UpdateState;
  private checking: Promise<UpdateState> | null = null;
  private installing: Promise<UpdateState> | null = null;
  private readonly releasesUrl: string;
  private readonly repoUrl: string;
  private readonly installDir: string;
  private readonly pubKeyJson: string;
  private readonly fetchImpl: typeof fetch;
  private readonly onRelaunch: () => void;

  constructor(
    opts: {
      currentVersion?: string;
      installDir?: string;
      releasesUrl?: string;
      repoUrl?: string;
      pubKeyJson?: string;
      fetchImpl?: typeof fetch;
      onRelaunch?: () => void;
    } = {},
  ) {
    super();
    this.installDir = opts.installDir ?? defaultInstallDir();
    this.releasesUrl = (
      opts.releasesUrl ??
      process.env.CORRA_RELEASES ??
      DEFAULT_RELEASES_URL
    ).replace(/\/+$/, "");
    this.repoUrl = (opts.repoUrl ?? DEFAULT_REPO_URL).replace(/\/+$/, "");
    this.pubKeyJson =
      opts.pubKeyJson ?? process.env.CORRA_RELEASE_PUBKEY ?? BUILT_IN_PUBKEY;
    this.fetchImpl = opts.fetchImpl ?? fetch;
    this.onRelaunch = opts.onRelaunch ?? (() => undefined);
    this.current = {
      status: "idle",
      currentVersion:
        opts.currentVersion ?? readInstalledVersion(this.installDir),
    };
  }

  tidy(): void {
    const parent = path.dirname(this.installDir);
    if (!fs.existsSync(parent)) return;
    for (const name of fs.readdirSync(parent)) {
      if (name.startsWith(ARCHIVE)) fs.rmSync(path.join(parent, name));
    }
  }

  state(): UpdateState {
    return { ...this.current };
  }

  private patch(next: Partial<UpdateState>): UpdateState {
    this.current = { ...this.current, ...next };
    this.emit("state", this.state());
    return this.state();
  }

  check(): Promise<UpdateState> {
    if (this.installing || INSTALLING.includes(this.current.status)) {
      return Promise.resolve(this.state());
    }
    this.checking ??= this.findUpdate().finally(() => {
      this.checking = null;
    });
    return this.checking;
  }

  install(): Promise<UpdateState> {
    this.installing ??= this.download().finally(() => {
      this.installing = null;
    });
    return this.installing;
  }

  private async latest(): Promise<string> {
    const res = await this.fetchImpl(
      `${this.releasesUrl}/latest/download/VERSION`,
    );
    if (!res.ok) {
      throw new Error(`The release server answered ${res.status}`);
    }
    const latest = (await res.text()).trim();
    if (!validVersion(latest)) {
      throw new Error(`Unexpected release version: ${latest}`);
    }
    return latest;
  }

  private async found(latest: string): Promise<UpdateState> {
    if (!isNewer(latest, this.current.currentVersion)) {
      return this.patch({
        status: "up_to_date",
        availableVersion: undefined,
        changesUrl: undefined,
        appOnly: undefined,
        error: undefined,
      });
    }
    const appOnly = await this.sameShell(latest);
    if (this.installing) return this.state();
    return this.patch({
      status: "available",
      availableVersion: latest,
      changesUrl: compareUrl(this.current.currentVersion, latest, this.repoUrl),
      appOnly,
      error: undefined,
    });
  }

  private base(version: string): string {
    return `${this.releasesUrl}/download/${encodeURIComponent(version)}`;
  }

  private sums(version: string): Promise<string> {
    return fetchSignedSums(
      this.fetchImpl,
      this.base(version),
      version,
      this.pubKeyJson,
    );
  }

  private async sameShell(version: string): Promise<boolean> {
    const own = readShell(this.installDir);
    if (!own) return false;
    try {
      const res = await this.fetchImpl(`${this.base(version)}/${SHELL_FILE}`);
      if (!res.ok) return false;
      const theirs = Buffer.from(await res.arrayBuffer());
      if (theirs.toString("utf8").trim() !== own) return false;
      verifySha256Sums(
        await this.sums(version),
        SHELL_FILE,
        crypto.createHash("sha256").update(theirs).digest("hex"),
      );
      return true;
    } catch (e) {
      console.warn(`couldn't tell what ${version} changes`, e);
      return false;
    }
  }

  follow(version: string): Promise<UpdateState> {
    if (
      !validVersion(version) ||
      this.current.currentVersion === "dev" ||
      !isNewer(version, this.current.currentVersion)
    ) {
      return Promise.resolve(this.state());
    }
    this.installing ??= this.followTo(version).finally(() => {
      this.installing = null;
    });
    return this.installing;
  }

  private async followTo(version: string): Promise<UpdateState> {
    if (!(await this.sameShell(version))) return this.state();
    return this.replaceApp(version);
  }

  private async findUpdate(): Promise<UpdateState> {
    this.patch({ status: "checking", error: undefined });
    try {
      const latest = await this.latest();
      return this.installing ? this.state() : await this.found(latest);
    } catch (e) {
      if (this.installing) return this.state();
      return this.patch({
        status: this.current.availableVersion ? "available" : "error",
        error: plainProblem(e),
      });
    }
  }

  private async download(): Promise<UpdateState> {
    let version = this.current.availableVersion;
    try {
      version ??= await this.latest();
    } catch (e) {
      return this.patch({ status: "error", error: plainProblem(e) });
    }
    if (!isNewer(version, this.current.currentVersion)) {
      return this.patch({ status: "up_to_date", availableVersion: undefined });
    }
    this.patch({ status: "downloading", progressPct: 0, error: undefined });
    return (await this.sameShell(version))
      ? this.replaceApp(version)
      : this.replaceAll(version);
  }

  private async replaceApp(version: string): Promise<UpdateState> {
    const web = path.join(this.installDir, "web");
    return this.replace(version, WEB_ASSET, `${web}.next`, () => {
      if (!fs.existsSync(path.join(`${web}.next`, "index.html"))) {
        throw new Error(`${WEB_ASSET} has no app in it`);
      }
      swapIn(`${web}.next`, web);
      const named = path.join(this.installDir, "VERSION");
      fs.writeFileSync(`${named}.next`, `${version}\n`);
      fs.renameSync(`${named}.next`, named);
      this.patch({
        status: "up_to_date",
        currentVersion: version,
        availableVersion: undefined,
        changesUrl: undefined,
        appOnly: undefined,
        progressPct: undefined,
        error: undefined,
      });
      this.emit("swapped");
    });
  }

  private async replaceAll(version: string): Promise<UpdateState> {
    const next = `${this.installDir}.next`;
    return this.replace(version, ASSET, next, () => {
      fs.writeFileSync(path.join(next, "VERSION"), `${version}\n`);
      swapIn(next, this.installDir);
      this.patch({
        status: "restarting",
        currentVersion: version,
        availableVersion: undefined,
        progressPct: 100,
        error: undefined,
      });
      this.onRelaunch();
    });
  }

  private async replace(
    version: string,
    asset: string,
    next: string,
    swap: () => void,
  ): Promise<UpdateState> {
    const parent = path.dirname(this.installDir);
    const archive = path.join(
      parent,
      `${ARCHIVE}${process.pid}-${Date.now()}.tar.gz`,
    );
    try {
      fs.mkdirSync(parent, { recursive: true });
      const sums = await this.sums(version);
      const sha256 = await this.save(`${this.base(version)}/${asset}`, archive);
      this.patch({ status: "verifying", progressPct: 100 });
      verifySha256Sums(sums, asset, sha256);
      fs.rmSync(next, { recursive: true, force: true });
      fs.mkdirSync(next, { recursive: true });
      await execFileAsync("tar", ["-xzf", archive, "-C", next]);
      swap();
    } catch (e) {
      this.patch({
        status: "failed",
        availableVersion: version,
        appOnly: undefined,
        progressPct: undefined,
        error: plainProblem(e),
      });
    }
    fs.rmSync(archive, { force: true });
    fs.rmSync(next, { recursive: true, force: true });
    return this.state();
  }

  private async save(url: string, to: string): Promise<string> {
    const res = await this.fetchImpl(url);
    if (!res.ok || !res.body) {
      throw new Error(`The release server answered ${res.status} for ${url}`);
    }
    const total = Number(res.headers.get("content-length") ?? 0);
    const hash = crypto.createHash("sha256");
    let received = 0;
    let shown = 0;
    const count = (chunk: Buffer) => {
      hash.update(chunk);
      received += chunk.length;
      const pct = total
        ? Math.min(99, Math.round((received / total) * 100))
        : 0;
      if (pct > shown) {
        shown = pct;
        this.patch({ status: "downloading", progressPct: pct });
      }
      return chunk;
    };
    await pipeline(
      Readable.fromWeb(res.body as ReadableStream<Uint8Array>),
      async function* (parts: AsyncIterable<Uint8Array>) {
        for await (const part of parts) yield count(Buffer.from(part));
      },
      fs.createWriteStream(to),
    );
    return hash.digest("hex");
  }
}
