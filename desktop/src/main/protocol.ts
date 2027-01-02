import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import appPageDirectives from "../../../web/csp-app.json" with { type: "json" };
import directives from "../../../web/csp.json" with { type: "json" };
import pageDirectives from "../../../web/csp-page.json" with { type: "json" };
import sceneDirectives from "../../../web/csp-scene.json" with { type: "json" };

export const CORRA_APP_SCHEME = "corra-app";
export const CORRA_APP_ORIGIN = `${CORRA_APP_SCHEME}://local`;

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".json": "application/json; charset=utf-8",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".wasm": "application/wasm",
  ".webmanifest": "application/manifest+json",
};

const OPENS_OUTSIDE = new Set(["https:", "http:", "mailto:"]);

export function isAllowedExternalUrl(raw: string): boolean {
  return URL.canParse(raw) && OPENS_OUTSIDE.has(new URL(raw).protocol);
}

export function isAppPage(raw: string, devUrl?: string): boolean {
  if (!URL.canParse(raw)) return false;
  const at = new URL(raw);
  if (at.pathname !== "/") return false;
  if (at.protocol === `${CORRA_APP_SCHEME}:`) return at.host === "local";
  return !!devUrl && at.origin === new URL(devUrl).origin;
}

export function resolveStartTarget(opts: {
  devUrl?: string;
  hash?: string;
  popout?: boolean;
}): string {
  const hash = opts.hash
    ? opts.hash.startsWith("#")
      ? opts.hash
      : `#${opts.hash}`
    : "";
  const query = opts.popout ? "?popout=1" : "";
  if (opts.devUrl) {
    return `${opts.devUrl.replace(/\/+$/, "")}/${query}${hash}`;
  }
  return `${CORRA_APP_ORIGIN}/${query}${hash}`;
}

export const previousWebDir = (webDir: string) => `${webDir}.prev`;

export function resolveStaticAsset(
  webDir: string,
  pathname: string,
): { filePath: string; contentType: string } | null {
  const root = path.resolve(webDir);
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  const rel = decoded.replace(/^\/+/, "");
  const candidate = rel
    ? path.resolve(root, rel)
    : path.join(root, "index.html");
  if (candidate !== root && !candidate.startsWith(root + path.sep)) {
    return null;
  }
  if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
    const ext = path.extname(candidate).toLowerCase();
    return {
      filePath: candidate,
      contentType: MIME[ext] ?? "application/octet-stream",
    };
  }
  const fallback = path.join(root, "index.html");
  if (fs.existsSync(fallback) && fs.statSync(fallback).isFile()) {
    return { filePath: fallback, contentType: MIME[".html"] };
  }
  return null;
}

export function appCsp(hubUrl: string | null): string {
  const socket = hubSocket(hubUrl);
  return directives
    .map((d) => (socket && d.startsWith("connect-src ") ? `${d} ${socket}` : d))
    .join("; ");
}

function hubSocket(hubUrl: string | null): string | null {
  if (!hubUrl) return null;
  try {
    const u = new URL(hubUrl);
    return `${u.protocol === "https:" ? "wss:" : "ws:"}//${u.host}`;
  } catch {
    return null;
  }
}

export type LocalDirs = { uploads?: string; blobs?: string };

const THREAD_ID =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const SHA256 = /^[0-9a-f]{64}$/;
const SHOWN = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json",
      "cache-control": "no-store",
    },
  });
}

export function safeUploadName(raw: string): string {
  const base = raw.split(/[/\\]/).pop() ?? raw;
  const clean = [...base]
    .filter((c) => !/\p{Cc}/u.test(c))
    .slice(0, 180)
    .join("");
  return clean.trim().replace(/^\.+/, "") || "file";
}

function wholeFile(req: Request): ReadableStream<Uint8Array> | null {
  const size = req.headers.get("x-corra-size");
  if (size === null || !req.body) return null;
  let left = Number(size);
  return req.body.pipeThrough(
    new TransformStream<Uint8Array, Uint8Array>({
      transform(part, to) {
        left -= part.byteLength;
        to.enqueue(part);
      },
      flush(to) {
        if (left > 0) to.error(new Error("the upload was cut short"));
      },
    }),
  );
}

async function localUpload(
  req: Request,
  u: URL,
  dirs: LocalDirs | null,
): Promise<Response> {
  if (req.method !== "POST") return json(405, { error: "Upload with POST" });
  if (!dirs) {
    return json(503, {
      error: "corra-runner isn't installed on this computer",
    });
  }
  if (typeof dirs.uploads !== "string") {
    return json(503, {
      error:
        "corra-runner on this computer is too old to take attachments. Update it and try again.",
    });
  }
  const thread = u.pathname.slice("/local-upload/".length);
  if (!THREAD_ID.test(thread)) return json(404, { error: "No such thread" });
  const name = safeUploadName(u.searchParams.get("name") ?? "");
  const dir = path.join(dirs.uploads, thread);
  const prefix = crypto.randomBytes(4).toString("hex");
  const dest = path.join(dir, `${prefix}-${name}`);
  const part = path.join(dir, `.${prefix}-${name}.part`);
  try {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const body = wholeFile(req) ?? req.body;
    if (body) {
      await pipeline(
        Readable.fromWeb(body as import("node:stream/web").ReadableStream),
        fs.createWriteStream(part, { mode: 0o600 }),
      );
    } else {
      fs.writeFileSync(part, "", { mode: 0o600 });
    }
    fs.renameSync(part, dest);
    return json(200, { name, path: dest, size: fs.statSync(dest).size });
  } catch (e) {
    fs.rmSync(part, { force: true });
    return json(500, { error: `couldn't save ${name}: ${String(e)}` });
  }
}

function shelvedBlob(u: URL, dirs: LocalDirs | null): Response | null {
  const sha = u.pathname.slice("/blob/".length);
  if (typeof dirs?.blobs !== "string" || !SHA256.test(sha)) return null;
  let bytes: Buffer;
  try {
    bytes = fs.readFileSync(path.join(dirs.blobs, sha.slice(0, 2), sha));
  } catch {
    return null;
  }
  if (crypto.createHash("sha256").update(bytes).digest("hex") !== sha) {
    return null;
  }
  const asked = u.searchParams.get("type") ?? "";
  return new Response(new Uint8Array(bytes), {
    status: 200,
    headers: {
      "content-type": SHOWN.has(asked) ? asked : "application/octet-stream",
      "content-security-policy": "default-src 'none'; sandbox",
      "cache-control": "private, max-age=31536000, immutable",
    },
  });
}

const THEME_FILE =
  /^\/themes(?:\/[a-z0-9-]+\/[a-z0-9-]+\/[a-zA-Z0-9][\w.-]*)?$/;
const ownPolicy: Record<string, string[] | undefined> = {
  "/scene.html": sceneDirectives,
  "/page.html": pageDirectives,
  "/app.html": appPageDirectives,
};

const THEME_POLICY = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

function themeCopy(dir: string, pathname: string): string {
  const name = pathname.slice("/themes".length).replace(/^\//, "");
  return path.join(dir, name || "list.json");
}

function keptTheme(file: string): Response | null {
  let bytes: Buffer;
  try {
    bytes = fs.readFileSync(file);
  } catch {
    return null;
  }
  const ext = path.extname(file).toLowerCase();
  return new Response(new Uint8Array(bytes), {
    status: 200,
    headers: {
      "content-type":
        ext === ".js"
          ? "text/plain; charset=utf-8"
          : (MIME[ext] ?? "application/octet-stream"),
      "content-security-policy": THEME_POLICY,
      "cache-control": "no-cache",
    },
  });
}

async function theme(
  pathname: string,
  hub: string | null,
  dir: string | null,
  ask: typeof fetch,
): Promise<Response> {
  if (!THEME_FILE.test(pathname)) return json(404, { error: "No such theme" });
  const copy = dir ? themeCopy(dir, pathname) : null;
  const listed = pathname === "/themes";
  const kept = copy && !listed ? keptTheme(copy) : null;
  if (kept) return kept;
  try {
    if (!hub) throw new Error("no hub");
    const got = await ask(`${hubBase(hub)}${pathname}`);
    if (!got.ok) throw new Error(`the hub answered ${got.status}`);
    const bytes = Buffer.from(await got.arrayBuffer());
    if (copy) {
      fs.mkdirSync(path.dirname(copy), { recursive: true });
      const part = `${copy}.${crypto.randomBytes(4).toString("hex")}.part`;
      fs.writeFileSync(part, bytes);
      fs.renameSync(part, copy);
      return keptTheme(copy) ?? json(500, { error: "The copy is gone" });
    }
    return new Response(new Uint8Array(bytes), {
      status: 200,
      headers: {
        "content-type":
          got.headers.get("content-type") ?? "application/octet-stream",
        "content-security-policy": THEME_POLICY,
      },
    });
  } catch {
    const last = copy ? keptTheme(copy) : null;
    return last ?? json(502, { error: "Couldn't get the theme" });
  }
}

const HUB_PROXY_PREFIXES = [
  "/auth/",
  "/download/",
  "/upload/",
  "/media/",
  "/blob/",
];
const PICTURES = /^\/(blob|media)\//;
const hubAuthHeaders = new Map<string, string>();

export type Pictures = { fetch: typeof fetch; forget: () => Promise<void> };

function hubBase(hubUrl: string): string {
  return hubUrl.trim().replace(/\/+$/, "");
}

export function setHubAuthToken(hubUrl: string, token: string | null): void {
  const base = hubBase(hubUrl);
  if (!base) return;
  if (token) hubAuthHeaders.set(base, `Bearer ${token}`);
  else hubAuthHeaders.delete(base);
}

function isHubProxyPath(pathname: string): boolean {
  return HUB_PROXY_PREFIXES.some((prefix) => pathname.startsWith(prefix));
}

export async function handleCorraAppRequest(
  req: Request,
  opts: {
    webDir: () => string;
    activeHubUrl: () => string | null;
    localDirs?: () => LocalDirs | null;
    themesDir?: () => string | null;
    fetchImpl?: typeof fetch;
    pictures?: Pictures;
  },
): Promise<Response> {
  const u = new URL(req.url);
  const local = opts.localDirs?.() ?? null;
  if (u.pathname.startsWith("/local-upload/")) {
    return localUpload(req, u, local);
  }
  const shelved = u.pathname.startsWith("/blob/")
    ? shelvedBlob(u, local)
    : null;
  if (shelved) return shelved;
  if (/^\/themes(\/|$)/.test(u.pathname)) {
    return theme(
      u.pathname,
      opts.activeHubUrl(),
      opts.themesDir?.() ?? null,
      opts.fetchImpl ?? fetch,
    );
  }
  if (isHubProxyPath(u.pathname)) {
    const hub = opts.activeHubUrl();
    if (!hub) {
      return new Response(JSON.stringify({ error: "No hub configured" }), {
        status: 503,
        headers: {
          "content-type": "application/json",
          "cache-control": "no-store",
        },
      });
    }
    const base = hubBase(hub);
    const target = `${base}${u.pathname}${u.search}`;
    const headers = new Headers();
    for (const key of [
      "content-type",
      "authorization",
      "cookie",
      "user-agent",
    ]) {
      const val = req.headers.get(key);
      if (val) headers.set(key, val);
    }
    const incomingAuth = req.headers.get("authorization");
    const remembered = hubAuthHeaders.get(base);
    if (u.pathname === "/auth/logout") {
      if (!incomingAuth && remembered) {
        headers.set("authorization", remembered);
      }
      hubAuthHeaders.delete(base);
      await opts.pictures?.forget();
    } else if (incomingAuth) {
      hubAuthHeaders.set(base, incomingAuth);
    } else if (remembered) {
      headers.set("authorization", remembered);
    }
    const sentAuth = headers.get("authorization");
    const init: RequestInit = {
      method: req.method,
      headers,
    };
    const file = wholeFile(req);
    if (file) {
      Object.assign(init, {
        body: file,
        duplex: "half",
        redirect: "error",
        window: null,
      });
    } else if (req.method !== "GET" && req.method !== "HEAD") {
      init.body = await req.arrayBuffer();
    }
    try {
      const picture = req.method === "GET" && PICTURES.test(u.pathname);
      const upstream = await (
        (picture && opts.pictures?.fetch) ||
        (opts.fetchImpl ?? fetch)
      )(target, init);
      const respHeaders = new Headers();
      const unpacked = upstream.headers.has("content-encoding");
      for (const key of [
        "content-type",
        "content-disposition",
        ...(unpacked ? [] : ["content-length"]),
        "cache-control",
        "x-content-type-options",
        "content-security-policy",
      ]) {
        const val = upstream.headers.get(key);
        if (val) respHeaders.set(key, val);
      }
      if (!upstream.ok) {
        respHeaders.set("cache-control", "no-store");
        if (
          upstream.status === 401 &&
          sentAuth &&
          hubAuthHeaders.get(base) === sentAuth
        ) {
          hubAuthHeaders.delete(base);
        }
      }
      return new Response(upstream.body ?? (await upstream.arrayBuffer()), {
        status: upstream.status,
        headers: respHeaders,
      });
    } catch {
      return new Response(JSON.stringify({ error: "Hub unreachable" }), {
        status: file ? 504 : 502,
        headers: {
          "content-type": "application/json",
          "cache-control": "no-store",
        },
      });
    }
  }

  const webDir = opts.webDir();
  const asset =
    (u.pathname.startsWith("/assets/") &&
      !fs.existsSync(path.join(webDir, u.pathname)) &&
      resolveStaticAsset(previousWebDir(webDir), u.pathname)) ||
    resolveStaticAsset(webDir, u.pathname);
  if (!asset) {
    return new Response("Not found", { status: 404 });
  }
  return new Response(fs.readFileSync(asset.filePath), {
    status: 200,
    headers: {
      "content-type": asset.contentType,
      "content-security-policy":
        ownPolicy[u.pathname]?.join("; ") ?? appCsp(opts.activeHubUrl()),
    },
  });
}
