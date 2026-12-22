import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";

const repo = path.resolve(import.meta.dirname, "../..");
const die = (text) => {
  console.error(text);
  process.exit(2);
};
const usage = () =>
  die(`usage: scripts/shots [--app URL] [--key-file FILE] [--wait MS] [--full] [--no-reset] [--theme ID] [--click NAME]... ROUTE...
  ROUTE is an app route like '#/', 'settings', 't/THREAD_ID' or 'project/PROJECT_ID', or a whole URL
  --app       the app to open; defaults to the dev hub's app (scripts/dev-hub up)
  --key-file  a file holding the hub's access key, for a hub that needs signing in
  --wait      how long each page settles before its screenshot, default 2000
  --full      make the window tall enough that nothing scrolls, so the shot holds every pane whole
  --no-reset  don't put the dev hub's seeded machines back before each page
  --theme     show the pages in this theme, by its id on the shelf CORRA_THEMES points at
  --click     click a button by its accessible name after the page loads, in order`);

let app = null;
let keyFile = null;
let wait = 2000;
let reset = true;
let full = false;
let theme = null;
const clicks: string[] = [];
const routes = [];
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--app") app = argv[++i];
  else if (a === "--key-file") keyFile = argv[++i];
  else if (a === "--wait") wait = Number(argv[++i]);
  else if (a === "--no-reset") reset = false;
  else if (a === "--full") full = true;
  else if (a === "--theme") theme = argv[++i];
  else if (a === "--click") clicks.push(argv[++i]);
  else if (a === "-h" || a === "--help" || a.startsWith("--")) usage();
  else routes.push(a);
}
if (
  !routes.length ||
  app === undefined ||
  keyFile === undefined ||
  theme === undefined ||
  !(wait >= 0)
)
  usage();

const readEnv = (file) =>
  Object.fromEntries(
    fs
      .readFileSync(file, "utf8")
      .split("\n")
      .filter((l) => l.includes("="))
      .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]),
  );

let devState = null;
const pointer = path.join(repo, ".dev", "hub.env");
if (fs.existsSync(pointer)) {
  const state = readEnv(pointer).STATE;
  if (state && fs.existsSync(path.join(state, "hub.env")))
    devState = { dir: state, ...readEnv(path.join(state, "hub.env")) };
}
if (!app) {
  if (!devState)
    die(
      "no dev hub is up in this checkout: start one with scripts/dev-hub up, or pass --app URL",
    );
  app = devState.APP_URL;
}
app = app.replace(/\/+$/, "");
const resetDev =
  reset &&
  devState &&
  devState.APP_URL === app &&
  fs.existsSync(path.join(devState.dir, "seed.json"));
const resetMachines = () =>
  resetDev &&
  execFileSync(
    process.execPath,
    [path.join(repo, "scripts/dev/hub.ts"), devState.dir, "reset-machines"],
    { stdio: "inherit" },
  );

let chromium;
try {
  ({ chromium } = createRequire(path.join(repo, "web", "package.json"))(
    "playwright",
  ));
} catch {
  die("Playwright is missing: cd web && pnpm install");
}
let browser;
try {
  browser = await chromium.launch();
} catch (e) {
  if (/Executable doesn't exist|install/i.test(e.message))
    die(
      "Playwright has no Chromium here: cd web && pnpm exec playwright install chromium",
    );
  throw e;
}

let storageState;
if (keyFile) {
  const key = fs.readFileSync(keyFile, "utf8").trim();
  const ctx = await browser.newContext();
  const r = await ctx.request.post(`${app}/auth/key`, { data: { key } });
  if (!r.ok()) {
    await browser.close();
    die(
      `signing in to ${app} failed: ${r.status()} ${(await r.text()).slice(0, 200)}`,
    );
  }
  storageState = await ctx.storageState();
  await ctx.close();
}
{
  const ctx = await browser.newContext({ storageState });
  const auth = await ctx.request
    .get(`${app}/auth/state`)
    .then((r) => r.json())
    .catch(() => null);
  await ctx.close();
  if (auth && !auth.signed_in)
    console.error(
      `${app} isn't signed in, so its pages show the sign-in screen; pass --key-file`,
    );
}

const isUrl = (r) => /^https?:\/\//.test(r);
const route = (r) => {
  const bare = (isUrl(r) ? new URL(r).hash : r)
    .replace(/^\/+/, "")
    .replace(/^#\/?/, "");
  return `#/${bare}`;
};
const slug = (r) =>
  route(r)
    .slice(2)
    .replace(
      /([0-9a-f]{8})-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-([0-9a-f]{12})/g,
      (_, a, b) => b.replace(/^0+/, "") || a,
    )
    .replace(/[^a-zA-Z0-9]+/g, "-")
    .replace(/^-|-$/g, "")
    .slice(0, 40) || "home";

function measure(W) {
  const doc = document.documentElement;
  const cut = [];
  for (const el of document.body.querySelectorAll("*")) {
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.left >= W || r.right <= W + 1) continue;
    let right = r.right;
    for (let a = el.parentElement; a && right > W + 1; a = a.parentElement) {
      if (getComputedStyle(a).overflowX !== "visible")
        right = Math.min(right, a.getBoundingClientRect().right);
    }
    if (right > W + 1) cut.push(el);
  }
  const leaves = cut.filter(
    (el) => !cut.some((o) => o !== el && el.contains(o)),
  );
  const name = (el) => {
    const cls =
      typeof el.className === "string"
        ? el.className.trim().split(/\s+/).slice(0, 4).join(".")
        : "";
    const text = (el.textContent || "")
      .trim()
      .replace(/\s+/g, " ")
      .slice(0, 30);
    return `<${el.tagName.toLowerCase()}${cls ? " ." + cls : ""}>${text ? ` "${text}"` : ""} to ${Math.round(el.getBoundingClientRect().right)}px`;
  };
  return {
    page: doc.scrollWidth > W + 1 ? doc.scrollWidth : 0,
    cut: leaves.slice(0, 3).map(name),
    more: Math.max(0, leaves.length - 3),
  };
}

function hidden() {
  let most = 0;
  for (const el of document.body.querySelectorAll("*")) {
    if (el instanceof HTMLTextAreaElement) continue;
    if (!/auto|scroll/.test(getComputedStyle(el).overflowY)) continue;
    if (!el.getClientRects().length) continue;
    most = Math.max(most, el.scrollHeight - el.clientHeight);
  }
  return most;
}

const TALLEST = 12000;
async function grow(page, size) {
  let height = size.height;
  for (let round = 0; round < 6 && height < TALLEST; round++) {
    const more = await page.evaluate(hidden);
    if (more <= 1) return;
    height = Math.min(TALLEST, height + more);
    await page.setViewportSize({ width: size.width, height });
    await page.waitForTimeout(300);
  }
  if ((await page.evaluate(hidden)) > 1)
    return `still scrolls at ${height}px tall`;
}

const out = fs.mkdtempSync(path.join(os.tmpdir(), "corra-shots-"));
console.log(out);
const sizes = [
  { width: 1440, height: 900, mobile: false },
  { width: 390, height: 844, mobile: true },
];
let problems = 0;
for (const [i, r] of routes.entries()) {
  for (const size of sizes) {
    for (const scheme of ["light", "dark"]) {
      resetMachines();
      const ctx = await browser.newContext({
        viewport: { width: size.width, height: size.height },
        colorScheme: scheme,
        isMobile: size.mobile,
        hasTouch: size.mobile,
        deviceScaleFactor: size.mobile ? 2 : 1,
        storageState,
      });
      if (theme)
        await ctx.addInitScript(
          (id) => localStorage.setItem("corra:theme-name", id),
          theme,
        );
      const page = await ctx.newPage();
      const found = [];
      page.on("pageerror", (e) =>
        found.push(`page error: ${e.message.split("\n")[0]}`),
      );
      page.on(
        "console",
        (m) =>
          m.type() === "error" &&
          found.push(`console error: ${m.text().split("\n")[0].slice(0, 200)}`),
      );
      const file = `${String(i + 1).padStart(2, "0")}-${slug(r)}-${size.width}-${scheme}.png`;
      try {
        await page.goto(isUrl(r) ? r : `${app}/${route(r)}`, {
          waitUntil: "load",
          timeout: 30000,
        });
        await page.evaluate(() => document.fonts.ready.then(() => true));
        for (const name of clicks)
          await page.getByRole("button", { name, exact: true }).first().click({ timeout: 10000 });
        await page.waitForTimeout(wait);
        const m = await page.evaluate(measure, size.width);
        if (m.page)
          found.push(
            `the page is ${m.page}px wide on a ${size.width}px screen`,
          );
        for (const c of m.cut) found.push(`cut off at the screen's edge: ${c}`);
        if (m.more) found.push(`and ${m.more} more cut off`);
        const short = full && (await grow(page, size));
        if (short) found.push(short);
        await page.screenshot({ path: path.join(out, file) });
      } catch (e) {
        found.push(`couldn't load it: ${e.message.split("\n")[0]}`);
      }
      problems += found.length;
      console.log(`${file}${found.length ? "" : "  ok"}`);
      for (const f of found) console.log(`    ${f}`);
      await ctx.close();
    }
  }
}

if (storageState) {
  const ctx = await browser.newContext({ storageState });
  await ctx.request.post(`${app}/auth/logout`).catch(() => {});
  await ctx.close();
}
await browser.close();
console.log(
  problems
    ? `${problems} problem${problems > 1 ? "s" : ""}; shots in ${out}`
    : `no problems; shots in ${out}`,
);
process.exit(problems ? 1 : 0);
