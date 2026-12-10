import fs from "node:fs";
import path from "node:path";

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

export function isAllowedExternalUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    return u.protocol === "https:" || u.protocol === "http:";
  } catch {
    return false;
  }
}

export function resolveStartTarget(opts: {
  devUrl?: string;
  hash?: string;
}): string {
  const hash = opts.hash
    ? opts.hash.startsWith("#")
      ? opts.hash
      : `#${opts.hash}`
    : "";
  if (opts.devUrl) {
    return `${opts.devUrl.replace(/\/+$/, "")}/${hash}`;
  }
  return `${CORRA_APP_ORIGIN}/${hash}`;
}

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

const HUB_PROXY_PREFIXES = [
  "/auth/",
  "/download/",
  "/upload/",
  "/media/",
  "/blob/",
];
const hubAuthHeaders = new Map<string, string>();

function isHubProxyPath(pathname: string): boolean {
  return HUB_PROXY_PREFIXES.some((prefix) => pathname.startsWith(prefix));
}

export async function handleCorraAppRequest(
  req: Request,
  opts: {
    webDir: () => string;
    activeHubUrl: () => string | null;
    fetchImpl?: typeof fetch;
  },
): Promise<Response> {
  const u = new URL(req.url);
  if (isHubProxyPath(u.pathname)) {
    const hub = opts.activeHubUrl();
    if (!hub) {
      return new Response(JSON.stringify({ error: "No hub configured" }), {
        status: 503,
        headers: { "content-type": "application/json" },
      });
    }
    const base = hub.replace(/\/+$/, "");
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
    if (u.pathname === "/auth/logout") {
      hubAuthHeaders.delete(base);
    } else if (incomingAuth) {
      hubAuthHeaders.set(base, incomingAuth);
    } else {
      const remembered = hubAuthHeaders.get(base);
      if (remembered) headers.set("authorization", remembered);
    }
    const init: RequestInit = {
      method: req.method,
      headers,
    };
    if (req.method !== "GET" && req.method !== "HEAD") {
      init.body = await req.arrayBuffer();
    }
    try {
      const upstream = await (opts.fetchImpl ?? fetch)(target, init);
      const respHeaders = new Headers();
      for (const key of [
        "content-type",
        "content-disposition",
        "content-length",
        "cache-control",
        "x-content-type-options",
        "content-security-policy",
      ]) {
        const val = upstream.headers.get(key);
        if (val) respHeaders.set(key, val);
      }
      return new Response(upstream.body ?? (await upstream.arrayBuffer()), {
        status: upstream.status,
        headers: respHeaders,
      });
    } catch {
      return new Response(JSON.stringify({ error: "Hub unreachable" }), {
        status: 502,
        headers: { "content-type": "application/json" },
      });
    }
  }

  const asset = resolveStaticAsset(opts.webDir(), u.pathname);
  if (!asset) {
    return new Response("Not found", { status: 404 });
  }
  return new Response(fs.readFileSync(asset.filePath), {
    status: 200,
    headers: { "content-type": asset.contentType },
  });
}
