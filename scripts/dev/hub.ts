import fs from "node:fs";
import path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import type { AppCall } from "../../web/src/proto/AppCall.ts";
import type { AppReplies } from "../../web/src/proto/AppReplies.ts";
import type { HubToApp } from "../../web/src/proto/HubToApp.ts";
import { openDatabase } from "./database.ts";
import { ANYTHING_ELSE, keywordList } from "./keywords.ts";
import {
  DAY,
  HOUR,
  MIN,
  SERVER_THREADS,
  id,
  putServerFiles,
  putServers,
} from "./servers.ts";

const [stateDir, command, ...rest] = process.argv.slice(2);
if (!stateDir || !command) {
  console.error(
    "usage: node scripts/dev/hub.ts STATE_DIR call|snapshot|wait-machine|wait-thread|seed|reset-machines|routes|status|keywords ...",
  );
  process.exit(2);
}

const env = Object.fromEntries(
  fs
    .readFileSync(path.join(stateDir, "hub.env"), "utf8")
    .split("\n")
    .filter((l) => l.includes("="))
    .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]),
);
const HUB = env.HUB_URL;
const APP = env.APP_URL;
const DB_PATH = path.join(stateDir, "data", "corra.db");
const SEED_PATH = path.join(stateDir, "seed.json");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

type Snapshot = Extract<HubToApp, { t: "snapshot" }>;

function ask<T>(
  send: AppCall | null,
  take: (m: HubToApp) => T | undefined,
): Promise<T> {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(HUB.replace(/^http/, "ws") + "/app", ["corra.v1"]);
    const timer = setTimeout(() => {
      ws.close();
      reject(new Error(`no reply from ${HUB} within 30s`));
    }, 30000);
    const done = (f: () => void) => {
      clearTimeout(timer);
      ws.close();
      f();
    };
    ws.onopen = () => send && ws.send(JSON.stringify({ ...send, id: 1 }));
    ws.onerror = () => done(() => reject(new Error(`couldn't reach ${HUB}`)));
    ws.onmessage = (ev) => {
      const m: HubToApp = JSON.parse(String(ev.data));
      if (m.t === "reply" && m.id === 1 && m.err)
        return done(() => reject(new Error(m.err)));
      try {
        const v = take(m);
        if (v !== undefined) done(() => resolve(v));
      } catch (e) {
        done(() => reject(e));
      }
    };
  });
}

function call<C extends AppCall>(c: C): Promise<AppReplies[C["op"]]> {
  return ask(c, (m) =>
    m.t === "reply" && m.id === 1
      ? ((m.ok ?? null) as AppReplies[C["op"]])
      : undefined,
  );
}

const snapshot = () =>
  ask<Snapshot>(null, (m) => (m.t === "snapshot" ? m : undefined));

async function waitFor(what, fn, seconds = 60) {
  const until = Date.now() + seconds * 1000;
  while (Date.now() < until) {
    const v = await fn().catch(() => undefined);
    if (v) return v;
    await sleep(500);
  }
  throw new Error(`timed out waiting for ${what}`);
}

function open() {
  const db = openDatabase(DB_PATH);
  db.exec("PRAGMA busy_timeout = 5000");
  return db;
}

const PHONE_TOKEN = "cm-seed-phone-token";
const PHONE_THREAD = 1;

const MACHINES = [
  {
    n: 1,
    name: "corra-website-7f3a",
    provider: "modal",
    kind: "vm",
    status: "connected",
    seen: 0,
  },
  {
    n: 2,
    name: "corra-api-91c2",
    provider: "sprites",
    kind: "sprite",
    status: "asleep",
    seen: 5 * HOUR,
    sleep: true,
  },
  {
    n: 3,
    name: "corra-docs-2d8e",
    provider: "modal",
    kind: "vm",
    status: "creating",
    seen: null,
  },
  {
    n: 4,
    name: "corra-infra-c40b",
    provider: "daytona",
    kind: "sandbox",
    status: "offline",
    seen: 3 * MIN,
  },
  {
    n: 5,
    name: "corra-mobile-5e1f",
    provider: "e2b",
    kind: "sandbox",
    status: "failed",
    seen: null,
  },
  {
    n: 6,
    name: "corra-legacy-8b07",
    provider: "modal",
    kind: "vm",
    status: "destroying",
    seen: 2 * DAY,
  },
  {
    n: 7,
    name: "laptop",
    provider: "existing",
    status: "offline",
    seen: 2 * HOUR,
  },
  {
    n: 8,
    name: "corra-phone-7a1c",
    provider: "agent37",
    kind: "android",
    status: "connected",
    seen: 0,
  },
  {
    n: 9,
    name: "corra-search-3e6d",
    provider: "sail",
    kind: "vm",
    size: "8x16",
    status: "asleep",
    seen: 2 * HOUR,
    sleep: true,
  },
  {
    n: 10,
    name: "corra-manager-4c1e",
    provider: "modal",
    kind: "vm",
    size: "4x8",
    status: "connected",
    seen: 0,
  },
  {
    n: 11,
    name: "corra-manager-9d2b",
    provider: "modal",
    kind: "vm",
    size: "4x8",
    status: "asleep",
    seen: 3 * HOUR,
    sleep: true,
  },
];

const PROJECTS = [
  {
    n: 1,
    name: "website",
    repos: ["website", "design-system"],
    machine: 1,
    settings: { model: "opus", effort: "high" },
  },
  { n: 2, name: "api", repos: ["api"], machine: 2 },
  { n: 3, name: "docs", repos: ["docs"], machine: 3 },
  { n: 4, name: "infra", repos: ["infra", "terraform-modules"], machine: 4 },
  { n: 5, name: "mobile", repos: ["mobile"], machine: 5 },
  { n: 6, name: "legacy", repos: ["legacy"], machine: 6 },
  { n: 7, name: "playground", repos: ["playground"], machine: null },
  { n: 8, name: "laptop", repos: [], machine: 7, paired: true, path: "~" },
  { n: 9, name: "search", repos: ["search"], machine: 9 },
  { n: 10, name: "manager", repos: [], machine: 10, trusted: true },
  {
    n: 11,
    name: "manager-2",
    repos: [],
    machine: 7,
    paired: true,
    path: "~/manager",
    trusted: true,
  },
  { n: 12, name: "manager-3", repos: [], machine: 11, trusted: true },
];

const QUESTIONS = [
  {
    question: "Which layout should the project page use?",
    header: "Layout",
    options: [
      {
        label: "Two columns",
        description: "Machine and settings on the left, threads on the right.",
      },
      {
        label: "One column",
        description: "Everything stacked, as on a phone.",
      },
      { label: "Tabs", description: "Overview, Threads and Settings as tabs." },
    ],
    multi_select: false,
  },
  {
    question: "Which checks should run before I push?",
    header: "Checks",
    options: [
      { label: "cargo clippy" },
      { label: "pnpm build" },
      { label: "pnpm test" },
    ],
    multi_select: true,
  },
];

const ANSWER =
  "The test was flaky because the login form submitted before the session cookie was written.\n\n" +
  "- `web/src/auth/login.ts:58` now waits for `saveSession()` before redirecting.\n" +
  "- `tests/login.spec.ts` gets a retry-free run: 50 runs, 0 failures.\n\n" +
  "```ts\nawait saveSession(token)\nlocation.hash = next\n```\n\n" +
  "Pushed to `fix-flaky-login`; CI is green.";

const tool = (name, input, output, status = "completed") => ({
  name,
  input,
  output,
  status,
});
const agent = (input, output, info, kids, status = "completed") => ({
  ...tool("Agent", input, output, status),
  info,
  kids,
});

const OWN_THREADS = [
  {
    n: 1,
    project: 1,
    title: "Mobile push notifications",
    status: "running",
    ago: 1 * MIN,
    turns: [
      {
        text: "Add Web Push for finished threads, and make it work on Android Chrome.",
        items: [
          {
            text: "I'll start with the service worker and the subscription flow.",
          },
          tool(
            "Bash",
            {
              command: "git log --oneline -5",
              description: "Show recent commits",
            },
            "4f1c2a9 Show unread counts in the sidebar\n0b7e113 Fold long tool output",
          ),
          tool(
            "Read",
            { file_path: "~/projects/website/website/src/sw.ts" },
            '     1\tself.addEventListener("push", (e) => {\n     2\t  const data = e.data?.json()\n     3\t})',
          ),
          tool(
            "Grep",
            { pattern: "pushManager", output_mode: "files_with_matches" },
            "src/lib/notify.ts\nsrc/sw.ts",
          ),
          agent(
            {
              description: "Check push support on Android",
              prompt: "Find which Android browsers support Web Push today.",
              model: "haiku",
            },
            "Async agent launched successfully. (This tool result is internal metadata.)\nagentId: a5eed",
            {
              background: true,
              model: "claude-haiku-5-5",
              kind: "general-purpose",
              tokens: 20400,
              tool_uses: 4,
            },
            [
              tool(
                "WebSearch",
                { query: "web push android chrome firefox support" },
                "Chrome, Firefox and Samsung Internet support it.",
              ),
            ],
          ),
          tool(
            "Bash",
            {
              command: "pnpm test -- notify",
              description: "Run the notification tests",
            },
            null,
            "running",
          ),
        ],
        open: true,
      },
    ],
  },
  {
    n: 2,
    project: 1,
    title: "Pick a layout for the project page",
    status: "waiting",
    ago: 4 * MIN,
    turns: [
      {
        text: "Redesign the project page. Ask me before you pick a layout.",
        items: [
          { text: "I need two decisions before I go on." },
          tool("AskUserQuestion", { questions: QUESTIONS }, null, "running"),
        ],
        request: { type: "question", questions: QUESTIONS },
        open: true,
      },
    ],
  },
  {
    n: 3,
    project: 1,
    title: "Deploy the preview site",
    status: "waiting",
    ago: 7 * MIN,
    turns: [
      {
        text: "Deploy the preview build so I can check it on my phone.",
        items: [
          { text: "The build is ready; I'll deploy it." },
          tool(
            "Bash",
            {
              command: "pnpm deploy --preview",
              description: "Deploy the preview build",
            },
            null,
            "running",
          ),
        ],
        request: {
          type: "tool_approval",
          tool: "Bash",
          input: {
            command: "pnpm deploy --preview",
            description: "Deploy the preview build",
          },
          for_session: true,
        },
        open: true,
      },
    ],
  },
  {
    n: 4,
    project: 1,
    title: "Fix the flaky login test",
    status: "idle",
    ago: 40 * MIN,
    turns: [
      {
        text: "The login test fails about one run in ten. Find out why and fix it.",
        items: [
          agent(
            {
              description: "Find where the session cookie is written",
              prompt: "Find every place the session cookie is written.",
              subagent_type: "Explore",
            },
            "It is written only in `saveSession()` in web/src/auth/session.ts, after an await.\nagentId: a5eed2\n<usage>subagent_tokens: 48210\ntool_uses: 12\nduration_ms: 184000</usage>",
            {
              background: false,
              model: "claude-haiku-5-5",
              kind: "Explore",
              tokens: 48210,
              tool_uses: 12,
              duration_ms: 184000,
            },
            [
              tool(
                "Grep",
                { pattern: "session=" },
                "web/src/auth/session.ts:22",
              ),
              tool(
                "Read",
                {
                  file_path:
                    "~/projects/website/website/web/src/auth/session.ts",
                },
                "    22\tdocument.cookie = `session=${token}`",
              ),
            ],
          ),
          { text: "I'll run it in a loop to catch the failure." },
          tool(
            "Bash",
            {
              command: "for i in $(seq 50); do pnpm test login || break; done",
              description: "Run the login test 50 times",
            },
            'FAIL tests/login.spec.ts > signs in\n  expected cookie "session" to be set',
          ),
          tool(
            "Read",
            { file_path: "~/projects/website/website/web/src/auth/login.ts" },
            "    56\tconst token = await res.text()\n    57\tlocation.hash = next\n    58\tsaveSession(token)",
          ),
          tool(
            "Edit",
            {
              file_path: "~/projects/website/website/web/src/auth/login.ts",
              old_string: "location.hash = next\nsaveSession(token)",
              new_string: "await saveSession(token)\nlocation.hash = next",
            },
            "The file has been updated.",
          ),
          tool(
            "Bash",
            {
              command: "for i in $(seq 50); do pnpm test login || break; done",
              description: "Run the login test 50 times",
            },
            "50 passed",
          ),
          { text: ANSWER },
        ],
      },
    ],
  },
  {
    n: 5,
    project: 1,
    title: "Release checklist",
    status: "idle",
    ago: 3 * HOUR,
    pinned: 2 * HOUR,
    turns: [
      {
        text: "Keep a checklist for releases in this thread.",
        items: [
          {
            text: "1. Bump the version\n2. Write the changelog\n3. Tag and push\n4. Check the release page",
          },
        ],
      },
    ],
  },
  {
    n: 6,
    project: 1,
    title: "Check push payload sizes",
    status: "idle",
    ago: 20 * MIN,
    startedBy: 1,
    turns: [
      {
        text: "Measure the size of each push payload we send.",
        items: [
          tool(
            "Grep",
            { pattern: "sendNotification" },
            "src/server/push.ts:41",
          ),
          { text: "Every payload is under 1 KB; the largest is 612 bytes." },
        ],
      },
    ],
  },
  {
    n: 7,
    project: 1,
    title: "Label saved env vars in Settings",
    status: "idle",
    ago: 2 * DAY,
    settled: 1 * DAY,
    turns: [
      {
        text: "Show each saved env var with its label in Settings.",
        items: [
          {
            text: "Done: labels show beside each variable, and the list sorts by label.",
          },
        ],
      },
    ],
  },
  {
    n: 8,
    project: 1,
    title: "Try a canvas renderer",
    status: "idle",
    ago: 3 * DAY,
    hidden: 2 * DAY,
    turns: [
      {
        text: "Try drawing the timeline on a canvas.",
        items: [
          {
            text: "It's faster but text selection breaks, so I'd keep the DOM.",
          },
        ],
      },
    ],
  },
  {
    n: 9,
    project: 2,
    title: "Rate limit the public endpoints",
    status: "error",
    ago: 5 * HOUR,
    turns: [
      {
        text: "Add a rate limit to every public endpoint.",
        items: [
          { text: "I'll find the public routes first." },
          tool(
            "Grep",
            { pattern: "pub fn route" },
            "src/routes/mod.rs:12\nsrc/routes/public.rs:8",
          ),
        ],
        failed:
          'API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}',
      },
    ],
  },
  {
    n: 10,
    project: 2,
    title: "Migrate to the new database driver",
    status: "idle",
    ago: 6 * HOUR,
    turns: [
      {
        text: "Move from the old driver to the new one.",
        items: [
          tool(
            "Bash",
            { command: "cargo test", description: "Run the tests" },
            "test result: ok. 214 passed; 0 failed",
          ),
          { text: "Migrated; all 214 tests pass." },
        ],
      },
    ],
  },
  {
    n: 11,
    project: 2,
    title: "Draft the API changelog",
    agent: "antigravity",
    status: "idle",
    ago: 26 * HOUR,
    turns: [
      {
        text: "Draft a changelog for the last ten merged pull requests.",
        items: [
          {
            text: "## Changes\n\n- Pagination on every list endpoint\n- Faster token checks",
          },
        ],
      },
      {
        text: "Have a subagent count the endpoints, and check the open pull requests meanwhile.",
        items: [
          {
            ...tool(
              "Agent",
              {
                description: "Endpoint counter",
                prompt:
                  "Count the public endpoints in src/api and report the number.",
              },
              "",
            ),
            subagent: {
              description: "Endpoint counter",
              prompt:
                "Count the public endpoints in src/api and report the number.",
              kind: "self",
              background: true,
            },
            kids: [
              tool(
                "Bash",
                {
                  command: "grep -c 'router\\.' src/api/*.ts",
                  description: "Count the routes",
                },
                "42",
              ),
              tool("corra.threads_list", { project: "api" }, "[]"),
            ],
            result: "There are 42 public endpoints in src/api.",
          },
          tool(
            "mcp_corra_github_list",
            { state: "open" },
            '[{"number": 118, "title": "Add pagination"}]',
          ),
          {
            text: "The subagent counted 42 endpoints, and one pull request is open: #118.",
          },
        ],
      },
    ],
  },
  {
    n: 22,
    project: 2,
    title: "Port the CLI flags to the new parser",
    agent: "codex",
    status: "idle",
    ago: 3 * HOUR,
    turns: [
      {
        text: "Port the CLI flags to the new parser.",
        items: [
          tool(
            "Read",
            { file_path: "~/projects/api/api/src/cli.rs" },
            "     1\tuse clap::Parser;",
          ),
          tool(
            "corra.github_checks",
            { ref: "cli-parser" },
            '{"failing": 0, "pending": 0}',
          ),
          { text: "Ported all 14 flags; checks are green." },
        ],
      },
    ],
  },
  {
    n: 24,
    project: 2,
    title: "Trace the slow invoice query",
    agent: "grok",
    settings: { model: "grok-4.7", effort: "high" },
    status: "idle",
    ago: 5 * HOUR,
    turns: [
      {
        text: "The invoice list takes two seconds. Find out why and fix it.",
        items: [
          tool(
            "Grep",
            { pattern: "FROM invoices", path: "~/projects/api/api/src" },
            "src/billing/invoices.rs:41: FROM invoices JOIN customers",
          ),
          tool(
            "Bash",
            {
              command:
                "sqlite3 dev.db 'EXPLAIN QUERY PLAN SELECT * FROM invoices'",
              description: "Show the query plan",
            },
            "SCAN invoices",
          ),
          tool(
            "Edit",
            {
              file_path: "~/projects/api/api/migrations/0042_invoices.sql",
              old_string: "",
              new_string:
                "CREATE INDEX invoices_by_customer ON invoices (customer_id);\n",
            },
            "Edited",
          ),
          {
            text: "The list read every invoice because `customer_id` had no index. With one it takes 12 ms.",
          },
        ],
      },
    ],
  },
  {
    n: 12,
    project: 3,
    title: "Rewrite the getting started guide",
    status: "starting",
    ago: 0,
    turns: [
      {
        text: "Rewrite the getting started guide for the new installer.",
        items: [],
        open: true,
      },
    ],
  },
  {
    n: 13,
    project: 4,
    title: "Why did the nightly backup fail?",
    status: "idle",
    unread: true,
    ago: 50 * MIN,
    turns: [
      {
        text: "The nightly backup failed; find out why.",
        items: [
          tool(
            "Bash",
            {
              command: "journalctl -u backup --since yesterday | tail -5",
              description: "Read the backup log",
            },
            "backup: disk full on /var/backups",
          ),
          {
            text: "The backup disk is full. Old snapshots past 30 days can go.",
          },
        ],
      },
    ],
  },
  {
    n: 14,
    project: 5,
    title: "Set up the Android build",
    status: "idle",
    ago: 9 * HOUR,
    turns: [
      {
        text: "Set up a release build for Android.",
        items: [{ text: "The machine failed to start, so nothing ran yet." }],
      },
    ],
  },
  {
    n: 15,
    project: 8,
    cwd: "~/homelab",
    title: "Upgrade the router firmware",
    status: "idle",
    ago: 30 * HOUR,
    turns: [
      {
        text: "Check whether the router has a newer firmware.",
        items: [{ text: "Version 4.2 is out; it fixes the Wi-Fi drops." }],
      },
    ],
  },
  {
    n: 16,
    project: 1,
    title: "Split the session store",
    status: "running",
    ago: 2 * MIN,
    turns: [
      {
        text: "Split the session store into a reader and a writer.",
        items: [
          tool("Grep", { pattern: "SessionStore" }, "src/session/store.ts:4"),
          {
            compaction: {
              trigger: "auto",
              pre_tokens: 168000,
              post_tokens: 24500,
              duration_ms: 41000,
            },
          },
          tool(
            "Read",
            { file_path: "~/projects/website/website/src/session/store.ts" },
            "     4\texport class SessionStore {",
          ),
          {
            text: "The store is split: `SessionReader` and `SessionWriter` share one cache.",
          },
        ],
      },
      {
        text: "/compact",
        items: [
          {
            compaction: {
              trigger: "manual",
              pre_tokens: 412000,
              post_tokens: 21400,
              duration_ms: 74000,
            },
          },
        ],
      },
      {
        text: "/compact",
        items: [
          {
            compaction: {
              error: "Conversation too long to summarize.",
              duration_ms: 3000,
            },
          },
        ],
      },
      { text: "/compact", items: [{ compaction: {}, running: true }] },
      {
        text: "/compact",
        items: [{ compaction: {}, running: true }],
        open: true,
      },
    ],
  },
  {
    n: 17,
    project: 1,
    title: "Ship the billing page",
    status: "idle",
    ago: 3 * MIN,
    turns: [
      {
        text: "Ship the billing page: API, UI and an end-to-end run, in parallel.",
        items: [
          tool(
            "corra.threads_start",
            {
              under_me: true,
              workspace: "worktree",
              threads: [
                { prompt: "Add GET /billing/invoices with pagination." },
                { prompt: "Build the billing page against the new endpoint." },
              ],
            },
            '{"threads":[…],"wake":"all","under_me":true,"workspace":"worktree"}',
          ),
          tool(
            "corra.threads_start",
            {
              under_me: true,
              prompt: "Review both branches for security issues.",
              agent: "antigravity",
              wake: "all",
            },
            '{"threads":[…],"wake":"all","under_me":true,"workspace":"folder"}',
          ),
          tool(
            "corra.threads_start",
            {
              under_me: true,
              prompt: "Run the end-to-end suite on a clean machine.",
              workspace: "fresh",
              wake: "all",
            },
            '{"threads":[…],"wake":"all","under_me":true,"workspace":"fresh"}',
          ),
          {
            text: "Four threads are on it under this one; I’ll hear back as they end.",
          },
        ],
      },
    ],
  },
  {
    n: 18,
    project: 1,
    title: "Add the invoices endpoint",
    status: "running",
    ago: 1 * MIN,
    startedBy: 17,
    under: { workspace: "worktree", batch: "b7c41e09" },
    turns: [
      {
        text: "Add GET /billing/invoices with pagination.",
        items: [
          tool(
            "Bash",
            {
              command: "cargo test billing",
              description: "Run the billing tests",
            },
            null,
            "running",
          ),
        ],
        open: true,
      },
    ],
  },
  {
    n: 19,
    project: 1,
    title: "Build the billing page",
    status: "waiting",
    ago: 2 * MIN,
    startedBy: 17,
    under: { workspace: "worktree", batch: "b7c41e09" },
    turns: [
      {
        text: "Build the billing page against the new endpoint.",
        items: [
          tool(
            "Bash",
            {
              command: "pnpm add @stripe/stripe-js",
              description: "Add the Stripe client",
            },
            null,
            "running",
          ),
        ],
        request: {
          type: "tool_approval",
          tool: "Bash",
          input: {
            command: "pnpm add @stripe/stripe-js",
            description: "Add the Stripe client",
          },
          for_session: false,
        },
        open: true,
      },
    ],
  },
  {
    n: 20,
    project: 1,
    title: "Review the billing branches",
    agent: "antigravity",
    status: "idle",
    ago: 2 * MIN,
    startedBy: 17,
    under: { workspace: "folder", batch: "c3a9d0f2" },
    turns: [
      {
        text: "Review both branches for security issues.",
        items: [
          {
            text: "No issues: every query is parameterised and the endpoint checks the account.",
          },
        ],
      },
    ],
  },
  {
    n: 21,
    project: 1,
    title: "Run the end-to-end suite",
    status: "error",
    ago: 2 * MIN,
    startedBy: 17,
    under: { workspace: "fresh", batch: "e81b5c44" },
    turns: [
      {
        text: "Run the end-to-end suite on a clean machine.",
        items: [],
        failed: "The fresh machine ran out of time before the suite finished.",
      },
    ],
  },
  {
    n: 23,
    project: 7,
    title: "Try a local model for code search",
    agent: "opencode",
    settings: { model: "opencode-go/deepseek-v4.1-flash", effort: "max" },
    status: "idle",
    ago: 3 * DAY,
    settled: 2 * DAY,
    turns: [
      {
        text: "Index the repo and answer where the search ranking lives.",
        items: [
          tool(
            "Grep",
            { pattern: "fn rank" },
            "src/search/rank.rs:12:pub fn rank(",
          ),
          { text: "Ranking lives in `src/search/rank.rs`." },
        ],
      },
    ],
  },
  {
    n: 25,
    project: 10,
    title: "Personal",
    status: "idle",
    ago: 9 * MIN,
    rules:
      "# What matters\nKeep threads moving and tell me only what needs me.\n\nSettle a thread once its work is on main.",
    turns: [
      {
        text: "See what is left of the release and hand it out.",
        items: [
          {
            text: "Two things are left. I started a thread in website for the changelog and one in api for the version bump.",
          },
        ],
      },
      {
        from: 26,
        text: "The api version is bumped and on `main`. Its thread can be settled.",
        items: [{ text: "Settled it. Only the changelog is left." }],
      },
    ],
  },
  {
    n: 26,
    project: 10,
    title: "Work",
    status: "running",
    ago: 2 * MIN,
    turns: [
      {
        text: "Every morning, go through the open pull requests and answer the easy ones.",
        items: [
          { text: "Six are open. I'm reading the first." },
          tool("corra.threads_list", { project: "api" }, null, "running"),
        ],
        open: true,
      },
    ],
  },
  {
    n: 27,
    project: 11,
    title: "Home server, backups and everything else that runs in the cupboard",
    status: "idle",
    ago: 2 * HOUR,
    turns: [
      {
        text: "Check the backups every week.",
        items: [{ text: "All three ran last night." }],
      },
    ],
  },
  {
    n: 28,
    project: 12,
    title: "Reading list",
    status: "idle",
    unread: true,
    ago: 20 * HOUR,
    turns: [
      {
        text: "Collect what I should read and sum it up on Sundays.",
        items: [{ text: "Four papers this week. The second one is worth it." }],
      },
    ],
  },
  {
    n: 29,
    project: 2,
    title: "Bump the API version",
    status: "idle",
    ago: 12 * MIN,
    startedBy: 25,
    under: { workspace: "worktree", batch: "c2d95b10" },
    turns: [
      {
        from: 25,
        text: "Bump the version in `Cargo.toml` and the docs to 2.4.0, then push to `main`.",
        items: [{ text: "Bumped both and pushed. CI is green." }],
      },
    ],
  },
];

const THREADS = [...OWN_THREADS, ...SERVER_THREADS];

function runnerBuild() {
  try {
    return createHash("sha256")
      .update(fs.readFileSync(path.join(stateDir, "bin", "corra-runner")))
      .digest("hex");
  } catch {
    return undefined;
  }
}

function seedAgents(m) {
  const claude = { kind: "claude", latest: "2.1.355" };
  const codex = { kind: "codex", latest: "0.179.0" };
  const others = [
    { kind: "antigravity", version: "1.6.2", latest: "1.6.2" },
    { kind: "opencode", version: "2.6.7", latest: "2.6.7" },
    { kind: "grok", version: "2.0.31", latest: "2.0.31" },
  ];
  if (m.provider === "existing")
    return [
      {
        ...claude,
        version: "2.1.341",
        update: { state: "outdated", latest: "2.1.355" },
      },
      {
        ...codex,
        version: "0.171.0",
        update: {
          state: "failed",
          to: "0.179.0",
          error: "npm couldn't install Codex: no space left on device",
        },
      },
      ...others,
    ];
  const old = m.status !== "connected";
  return [
    { ...claude, version: old ? "2.1.349" : "2.1.355" },
    { ...codex, version: "0.179.0" },
    ...others,
  ];
}

function machineRow(m, now, build) {
  const project = PROJECTS.find((p) => p.machine === m.n);
  const phone = m.provider === "agent37" && m.kind === "android";
  const info =
    m.status === "creating" || m.status === "failed"
      ? null
      : {
          hostname: m.provider === "existing" ? m.name : `${m.provider}-${m.n}`,
          os: "Linux 6.12",
          cpus: 4,
          memory_mb: 8192,
          runner_version: "0.1.0",
          runner_build: build,
          home: "/root",
          agents: seedAgents(m),
          disk_used_mb: 1250 + m.n * 310,
          kvm: false,
        };
  return {
    id: id("a", m.n),
    name: m.name,
    provider: m.provider,
    status: m.status,
    project:
      m.provider === "existing" ? null : project ? id("b", project.n) : null,
    size: m.provider === "existing" ? "existing" : (m.size ?? "4x8"),
    info: info && JSON.stringify(info),
    token_hash: phone
      ? createHash("sha256").update(PHONE_TOKEN).digest("hex")
      : `seed-${id("a", m.n)}`,
    provider_ref: phone || m.provider === "existing" ? null : `sb-seed-${m.n}`,
    sleep_ref: m.sleep ? `im-seed-${m.n}` : null,
    created_at: phone
      ? now - 1 * MIN
      : m.status === "creating" || m.status === "failed"
        ? now - 2 * MIN
        : now - 3 * DAY,
    last_seen: m.seen === null ? null : now - m.seen,
    kind: m.kind ?? null,
  };
}

function putMachine(db, m, now, build) {
  const r = machineRow(m, now, build);
  db.prepare(
    "INSERT INTO machines (id, name, provider, status, project, size, info, token_hash, provider_ref, created_at, last_seen, sleep_ref, kind) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET name = excluded.name, provider = excluded.provider, status = excluded.status, project = excluded.project, size = excluded.size, info = excluded.info, token_hash = excluded.token_hash, provider_ref = excluded.provider_ref, created_at = excluded.created_at, last_seen = excluded.last_seen, install_id = NULL, sleep_ref = excluded.sleep_ref, kind = excluded.kind, starting_since = NULL, fresh_for = NULL, expires_at = NULL, use_hub_logins = 0, apply_setup = 0",
  ).run(
    r.id,
    r.name,
    r.provider,
    r.status,
    r.project,
    r.size,
    r.info,
    r.token_hash,
    r.provider_ref,
    r.created_at,
    r.last_seen,
    r.sleep_ref,
    r.kind,
  );
  db.prepare("UPDATE machines SET awake_since = ? WHERE id = ?").run(
    m.status === "connected" ? now - 20 * MIN : null,
    r.id,
  );
}

function threadEvents(t, now) {
  const events = [];
  let ts = now - t.ago - t.turns.length * 4 * MIN;
  const push = (e) => events.push({ ts: (ts += 7000), e });
  const cwd = `/root/projects/${PROJECTS.find((p) => p.n === t.project).name}`;
  if (!t.agent || t.agent === "claude")
    push({
      kind: "session",
      session_id: id("d", t.n),
      model: "claude-opus-5-5",
      cwd,
      tools: ["Bash", "Read", "Edit", "Write", "Grep", "Glob", "Agent"],
      slash_commands: ["compact", "context", "review"],
      permission_mode: "default",
      models: [
        {
          id: "default",
          name: "Default (recommended)",
          resolved_model: "claude-opus-5-5",
        },
        { id: "opus", name: "Opus", resolved_model: "claude-opus-5-5" },
        { id: "haiku", name: "Haiku", resolved_model: "claude-haiku-5-5" },
      ],
      efforts: ["low", "medium", "high", "xhigh", "max"].map((e) => ({
        id: e,
        name: e[0].toUpperCase() + e.slice(1),
      })),
      modes: [],
    });
  for (const turnSpec of t.turns) {
    const turn = randomUUID();
    const sender = THREADS.find((x) => x.n === turnSpec.from);
    const input = [
      ...(sender
        ? [
            {
              type: "sender",
              thread: id("c", sender.n),
              title: sender.title,
              project: PROJECTS.find((p) => p.n === sender.project).name,
            },
          ]
        : []),
      { type: "text", text: turnSpec.text },
    ];
    push({ kind: "turn_started", turn, input, settings: {} });
    push({
      kind: "item_completed",
      turn,
      item: { id: `${turn}:input`, type: "user_message", content: input },
    });
    let lastTool;
    for (const it of turnSpec.items) {
      if (it.text !== undefined) {
        push({
          kind: "item_completed",
          turn,
          item: {
            id: `msg_seed${randomUUID().slice(0, 8)}:0`,
            type: "agent_message",
            text: it.text,
          },
        });
        continue;
      }
      if (it.page) {
        push({
          kind: "item_completed",
          turn,
          item: { id: `page:${randomUUID()}`, type: "app", page: it.page },
        });
        continue;
      }
      if (it.compaction) {
        const item = {
          id: `compact:${randomUUID()}`,
          type: "compaction",
          ...it.compaction,
        };
        push({
          kind: it.running ? "item_started" : "item_completed",
          turn,
          item,
        });
        continue;
      }
      const item = {
        id: `toolu_seed${randomUUID().replace(/-/g, "").slice(0, 16)}`,
        type: "tool_call",
        name: it.name,
        input: it.input,
        status: "running",
        ...(it.subagent ? { subagent: it.subagent } : {}),
      };
      push({ kind: "item_started", turn, item });
      for (const k of it.kids ?? [])
        push({
          kind: "item_completed",
          turn,
          item: {
            id: `toolu_seed${randomUUID().replace(/-/g, "").slice(0, 16)}`,
            parent: item.id,
            type: "tool_call",
            name: k.name,
            input: k.input,
            status: k.status,
            output: { text: k.output ?? "", is_error: false },
          },
        });
      if (it.info)
        push({
          kind: "item_completed",
          turn,
          item: {
            id: `agent:${item.id}`,
            parent: item.id,
            type: "agent_info",
            ...it.info,
          },
        });
      if (it.result)
        push({
          kind: "item_completed",
          turn,
          item: {
            id: `task:${item.id}`,
            parent: item.id,
            type: "task_result",
            status: "completed",
            text: it.result,
          },
        });
      if (it.status !== "running")
        push({
          kind: "item_completed",
          turn,
          item: {
            ...item,
            status: it.status,
            output: {
              text: it.output ?? "",
              is_error: !!it.error,
              ...(it.images && { images: it.images }),
              ...(it.parts && { parts: it.parts }),
            },
          },
        });
      lastTool = item.id;
    }
    if (turnSpec.request) {
      const request =
        turnSpec.request.type === "tool_approval"
          ? { ...turnSpec.request, tool_call: lastTool }
          : turnSpec.request;
      push({ kind: "request", id: `seed-request-${t.n}`, turn, request });
    }
    if (turnSpec.open) continue;
    const usage = seedUsage(t, events.length);
    if (turnSpec.failed)
      push({
        kind: "turn_completed",
        turn,
        outcome: "failed",
        usage,
        error: turnSpec.failed,
      });
    else push({ kind: "turn_completed", turn, outcome: "completed", usage });
    events.at(-1).compactions = turnSpec.items.filter(
      (it) => it.compaction && !it.running && !it.compaction.error,
    ).length;
  }
  return events;
}

const PRICES = {
  "claude-opus-5-5": ["anthropic", "Claude Opus 5.5", 4, 20, 0.2, 5],
  "claude-sonnet-5-5": ["anthropic", "Claude Sonnet 5.5", 2, 10, 0.1, 2.5],
  "claude-haiku-5-5": ["anthropic", "Claude Haiku 5.5", 0.1, 0.5, 0.01, 0.125],
  "gpt-6-sol": ["openai", "GPT-6 Sol", 2, 10, 0.2, 2.5],
  "gpt-6-luna": ["openai", "GPT-6 Luna", 0.1, 0.5, 0.01, 0.125],
  "gemini-4-neon": ["google", "Gemini 4 Neon", 3, 15, 0.15, 3],
  "gemini-4-hydrogen": ["google", "Gemini 4 Hydrogen", 1.5, 7.5, 0.075, 1.5],
  "grok-4.7": ["xai", "Grok 4.7", 2, 6, 0.5, 2],
  "opencode-go/kimi-k3": ["opencode-go", "Kimi K3", 3, 15, 0.3, 3],
};

function putPrices(db) {
  const put = db.prepare(
    "INSERT OR REPLACE INTO model_prices (provider, model, name, input, output, cache_read, cache_write) VALUES (?, ?, ?, ?, ?, ?, ?)",
  );
  for (const [model, [provider, name, ...price]] of Object.entries(PRICES))
    put.run(provider, model.replace(`${provider}/`, ""), name, ...price);
}

function putCorraSpend(db, now) {
  for (const m of MACHINES) {
    if (m.provider === "existing") continue;
    const mid = id("a", m.n);
    db.prepare("DELETE FROM machine_usage WHERE machine = ?").run(mid);
    const project = PROJECTS.find((p) => p.machine === m.n);
    const pid = project ? id("b", project.n) : null;
    const shapes: Record<string, [string, string, number]> = {
      modal: ["vm", "4x8", 5],
      sprites: ["sprite", "4x8", 4],
      daytona: ["sandbox", "4x8", 6],
      e2b: ["sandbox", "4x8", 3],
      agent37: ["android", "4x8", 2],
      sail: ["vm", "8x16", 5],
    };
    const shape = shapes[m.provider];
    if (!shape) continue;
    const [kind, size, hours] = shape;
    const span = db.prepare(
      "INSERT INTO machine_usage (machine, project, provider, kind, size, state, start_at, end_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    );
    for (let d = 1; d < 8; d++) {
      if ((d + m.n) % 4 === 0) continue;
      const end = now - d * DAY - ((m.n * 37) % 6) * HOUR - 5 * MIN;
      const start = end - (hours - (d % 2)) * HOUR;
      span.run(mid, pid, m.provider, kind, size, "awake", start, end);
    }
    if (m.status === "connected") {
      const start = now - 20 * MIN;
      span.run(mid, pid, m.provider, kind, size, "awake", start, null);
    }
    if (m.provider === "sprites") {
      span.run(
        mid,
        pid,
        m.provider,
        kind,
        size,
        "asleep",
        now - 2 * DAY,
        now - 12 * HOUR,
      );
    }
  }
  for (const project of PROJECTS) {
    db.prepare("DELETE FROM exa_calls WHERE project = ?").run(
      id("b", project.n),
    );
  }
  const exa = db.prepare(
    "INSERT INTO exa_calls (ts, tool, thread, project, usd) VALUES (?, ?, ?, ?, ?)",
  );
  const threads = [1, 4, 9, 11, 22, 23];
  for (const n of threads) {
    const t = THREADS.find((x) => x.n === n);
    if (!t) continue;
    const count = 3 + (n % 7);
    for (let i = 0; i < count; i++) {
      const ts = now - ((i * 11 + n * 3) % (6 * 24)) * HOUR - (i + 1) * MIN;
      const tool = [
        "web_search_exa",
        "web_fetch_exa",
        "web_search_advanced_exa",
      ][(i + n) % 3];
      const usd = tool === "web_fetch_exa" ? 0.001 : 0.007;
      exa.run(ts, tool, id("c", n), id("b", t.project), usd);
    }
  }
}

const REPORTS_COST = { claude: true, opencode: true };

const priceOf = (m) => {
  const price = PRICES[m.model]?.slice(2);
  return price
    ? (m.input_tokens * price[0] +
        m.output_tokens * price[1] +
        m.cache_read_tokens * price[2] +
        m.cache_write_tokens * price[3]) /
        1e6
    : undefined;
};

function seeded(n) {
  let a = n * 2654435761;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let x = Math.imul(a ^ (a >>> 15), 1 | a);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
}

function seedUsage(t, salt) {
  const rnd = seeded(t.n * 1000 + salt);
  const between = (lo, hi) => Math.round(lo + rnd() * (hi - lo));
  const agent = t.agent ?? "claude";
  const part = (model, scale) => {
    const m: {
      model: string;
      input_tokens: number;
      output_tokens: number;
      cache_read_tokens: number;
      cache_write_tokens: number;
      reasoning_tokens?: number;
      cost_usd?: number;
    } = {
      model,
      input_tokens: Math.round(between(2, 60) * scale),
      output_tokens: Math.round(between(300, 7000) * scale),
      cache_read_tokens: Math.round(between(20_000, 420_000) * scale),
      cache_write_tokens: Math.round(between(800, 30_000) * scale),
    };
    if (agent !== "claude")
      m.reasoning_tokens = Math.round(m.output_tokens * (0.2 + rnd() * 0.5));
    if (REPORTS_COST[agent] && PRICES[model]) m.cost_usd = priceOf(m);
    return m;
  };
  const models = {
    claude: () => [
      part(t.project === 2 ? "claude-sonnet-5-5" : "claude-opus-5-5", 1),
      ...(rnd() < 0.4 ? [part("claude-haiku-5-5", 0.3)] : []),
    ],
    codex: () => [
      part("gpt-6-sol", 1.4),
      ...(rnd() < 0.5 ? [part("gpt-6-luna", 0.4)] : []),
    ],
    antigravity: () => [part("gemini-4-neon", 1)],
    grok: () => [part("grok-4.7", 1)],
    opencode: () => [
      part(rnd() < 0.5 ? "opencode-go/kimi-k3" : "lmstudio/qwen3-coder-30b", 1),
    ],
  }[agent]();
  const sum = (k) => models.reduce((a, m) => a + (m[k] ?? 0), 0);
  return {
    input_tokens: sum("input_tokens"),
    output_tokens: sum("output_tokens"),
    cache_read_tokens: sum("cache_read_tokens"),
    cache_write_tokens: sum("cache_write_tokens"),
    ...(models.every((m) => m.cost_usd !== undefined)
      ? { cost_usd: sum("cost_usd") }
      : {}),
    ...(agent === "claude"
      ? {}
      : { reasoning_tokens: sum("reasoning_tokens") }),
    duration_ms: between(15_000, 420_000),
    models,
  };
}

function putUsage(
  db,
  thread,
  project,
  agent,
  turn,
  ts,
  usage,
  compactions = 0,
) {
  const ins = db.prepare(
    "INSERT OR IGNORE INTO usage_turns (turn, ts, model, thread, project, agent, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  );
  const counted = turn.startsWith("title:") ? 0 : 1;
  usage.models.forEach((m, i) =>
    ins.run(
      turn,
      ts,
      m.model,
      thread,
      project,
      agent,
      m.input_tokens,
      m.output_tokens,
      m.cache_read_tokens,
      m.cache_write_tokens,
      m.cost_usd ?? null,
      i === 0 ? counted : 0,
      i === 0 && counted ? usage.duration_ms : 0,
      i === 0 ? compactions : 0,
      m.reasoning_tokens ?? 0,
      m.cost_usd === undefined ? (priceOf(m) ?? null) : null,
    ),
  );
}

const TITLE_MODELS = {
  claude: "claude-haiku-5-5",
  codex: "gpt-6-luna",
  antigravity: "gemini-4-hydrogen",
};

function putTitle(db, t, tid, ts) {
  const agent = t.agent ?? "claude";
  const model = TITLE_MODELS[agent];
  if (!model) return;
  const rnd = seeded(t.n + 77);
  const m = {
    model,
    input_tokens: 900 + Math.round(rnd() * 600),
    output_tokens: 12 + Math.round(rnd() * 10),
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    cost_usd: undefined,
  };
  if (REPORTS_COST[agent]) m.cost_usd = priceOf(m);
  putUsage(db, tid, id("b", t.project), agent, `title:${tid}`, ts, {
    duration_ms: 0,
    models: [m],
  });
}

const LIMITS = {
  claude: [
    { key: "five_hour", label: "5-hour", used: 62, left: 1.3 * HOUR },
    { key: "seven_day", label: "Weekly", used: 19, left: 5.4 * DAY },
  ],
  codex: [
    { key: "five_hour", label: "5-hour", used: 4, left: 2.2 * HOUR },
    { key: "seven_day", label: "Weekly", used: 74, left: 4.8 * DAY },
  ],
  antigravity: [
    { key: "gemini-5h", label: "Gemini · 5-hour", used: 13, left: 4.5 * HOUR },
    {
      key: "gemini-weekly",
      label: "Gemini · Weekly",
      used: 58,
      left: 4.8 * DAY,
    },
  ],
  grok: [{ key: "weekly", label: "Weekly", used: 31, left: 3.2 * DAY }],
  opencode: [
    { key: "five_hour", label: "Go · 5-hour", used: 0, left: 5 * HOUR },
    { key: "seven_day", label: "Go · Weekly", used: 3, left: 6 * DAY },
    { key: "monthly", label: "Go · Monthly", used: 100, left: 12 * DAY },
  ],
};

function putLimits(db, now) {
  const ins = db.prepare(
    "INSERT INTO usage_readings (agent, account, at, reading) VALUES (?, 'machine:seed', ?, ?) ON CONFLICT(agent, account) DO UPDATE SET at = excluded.at, reading = excluded.reading",
  );
  for (const [agent, windows] of Object.entries(LIMITS)) {
    ins.run(
      agent,
      now,
      JSON.stringify({
        agent,
        updated_at: now,
        refreshable: false,
        complete: true,
        windows: windows.map((w) => ({
          key: w.key,
          label: w.label,
          used_pct: w.used,
          resets_at: Math.round(now + w.left),
          blocked: w.used >= 100,
        })),
      }),
    );
  }
}

function putHistory(db, t, tid, now) {
  const rnd = seeded(t.n);
  const count = 4 + Math.floor(rnd() * 14);
  for (let i = 0; i < count; i++) {
    const ts = now - t.ago - DAY - Math.floor(rnd() * 42 * DAY);
    putUsage(
      db,
      tid,
      id("b", t.project),
      t.agent ?? "claude",
      `seed-history-${t.n}-${i}`,
      ts,
      seedUsage(t, 500 + i),
      rnd() < 0.15 ? 1 : 0,
    );
  }
}

function putThread(db, t, now) {
  const tid = id("c", t.n);
  const p = PROJECTS.find((x) => x.n === t.project);
  const events = threadEvents(t, now);
  const reply =
    events.findLastIndex(
      ({ e }) => e.kind === "turn_completed" && e.outcome === "completed",
    ) + 1;
  const w = t.under;
  const short = tid.slice(-8);
  const worktree =
    w?.workspace === "worktree"
      ? `/home/corra/.corra/worktrees/${short}`
      : null;
  db.prepare("DELETE FROM events WHERE thread = ?").run(tid);
  db.prepare("DELETE FROM threads WHERE id = ?").run(tid);
  db.prepare(
    "INSERT INTO threads (id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, runner_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch, started_in, rules) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  ).run(
    tid,
    id("b", p.n),
    t.title,
    t.agent ?? "claude",
    p.machine && w?.workspace !== "fresh" ? id("a", p.machine) : null,
    t.agent && t.agent !== "claude" ? null : id("d", t.n),
    worktree ?? t.cwd ?? p.path ?? `~/projects/${p.name}`,
    JSON.stringify(
      t.settings ?? (t.agent && t.agent !== "claude" ? {} : (p.settings ?? {})),
    ),
    t.status,
    events.length,
    w ? now - DAY + t.n * 1000 : now - t.ago - DAY,
    now - t.ago,
    t.pinned ? now - t.pinned : null,
    t.settled ? now - t.settled : null,
    t.hidden ? now - t.hidden : null,
    t.startedBy ? id("c", t.startedBy) : null,
    reply,
    t.unread ? 0 : reply,
    w ? 1 : 0,
    worktree,
    worktree ? `corra/${short}` : null,
    t.startedBy ? `turn-${t.startedBy}-1` : null,
    t.rules ?? null,
  );
  const ins = db.prepare(
    "INSERT INTO events (thread, seq, ts, kind, packed) VALUES (?, ?, ?, ?, ?)",
  );
  events.forEach(({ ts, e }, i) => {
    ins.run(tid, i + 1, ts, e.kind, JSON.stringify(e));
    putServerFiles(db, tid, i + 1, e);
  });
  if (w) {
    const outcome = { idle: "done", error: "failed" }[t.status] ?? null;
    const last = t.turns.at(-1);
    db.prepare(
      "INSERT INTO waits (thread, waiter, batch, outcome, error, summary) VALUES (?, ?, ?, ?, ?, ?)",
    ).run(
      tid,
      id("c", t.startedBy),
      w.batch,
      outcome,
      last?.failed ?? null,
      outcome === "done"
        ? (last?.items.findLast((i) => i.text)?.text ?? null)
        : null,
    );
  }
  db.prepare("DELETE FROM usage_turns WHERE thread = ?").run(tid);
  for (const { ts, e, compactions } of events)
    if (e.kind === "turn_completed")
      putUsage(
        db,
        tid,
        id("b", p.n),
        t.agent ?? "claude",
        e.turn,
        ts,
        e.usage,
        compactions,
      );
  putHistory(db, t, tid, now);
  putTitle(db, t, tid, events[0]?.ts ?? now - t.ago);
  return { id: tid, last_seq: events.length, status: t.status };
}

async function seed() {
  const db = open();
  const now = Date.now();
  const build = runnerBuild();
  let threads: ReturnType<typeof putThread>[] = [];
  db.exec("BEGIN IMMEDIATE");
  db.exec("PRAGMA defer_foreign_keys = ON");
  try {
    for (const p of PROJECTS) {
      const pid = id("b", p.n);
      const m = MACHINES.find((x) => x.n === p.machine) ?? {
        provider: "modal",
        size: "4x8",
        kind: "vm",
      };
      const clash = db
        .prepare("SELECT id FROM projects WHERE name = ? AND id != ?")
        .get(p.name, pid);
      if (clash)
        throw new Error(
          `a project named ${p.name} already exists (${clash.id}); seed into a fresh dev hub`,
        );
      db.prepare(
        "INSERT INTO projects (id, name, repos, default_machine, computer, provider, size, settings, created_at, trusted, kind, path) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET name = excluded.name, repos = excluded.repos, default_machine = excluded.default_machine, computer = excluded.computer, provider = excluded.provider, size = excluded.size, settings = excluded.settings, created_at = excluded.created_at, trusted = excluded.trusted, kind = excluded.kind, path = excluded.path",
      ).run(
        pid,
        p.name,
        JSON.stringify(
          p.repos.map((r) => ({ name: r, github: `example/${r}` })),
        ),
        p.paired ? id("a", p.machine) : null,
        p.paired && !p.trusted ? id("a", p.machine) : null,
        m.provider,
        p.paired ? "existing" : (m.size ?? "4x8"),
        JSON.stringify(p.settings ?? {}),
        now - (30 - p.n) * DAY,
        p.trusted ? 1 : 0,
        m.kind ?? null,
        p.path ?? null,
      );
    }
    for (const m of MACHINES) putMachine(db, m, now, build);
    threads = THREADS.map((t) => putThread(db, t, now));
    putServers(db, stateDir, now);
    const gone = { n: 99, project: 2, ago: 2 * DAY };
    db.prepare("DELETE FROM usage_turns WHERE thread = ?").run(id("c", gone.n));
    putHistory(db, gone, id("c", gone.n), now);
    putLimits(db, now);
    putPrices(db);
    putCorraSpend(db, now);
    db.exec("COMMIT");
  } catch (e) {
    db.exec("ROLLBACK");
    throw e;
  }
  db.prepare("UPDATE settings SET phone_holder = ? WHERE id = 1").run(
    id("c", PHONE_THREAD),
  );
  fs.writeFileSync(path.join(stateDir, "phone-token"), PHONE_TOKEN);
  await call({ op: "set_settings", settings: { phone: true } });
  await call({ op: "set_settings", settings: { phone_size: "4x8" } });
  fs.writeFileSync(SEED_PATH, JSON.stringify({ build, threads }, null, 2));
  printSeeded();
}

function resetMachines() {
  if (!fs.existsSync(SEED_PATH))
    throw new Error(
      "nothing was seeded into this dev hub; run scripts/dev-hub seed first",
    );
  const seeded = JSON.parse(fs.readFileSync(SEED_PATH, "utf8"));
  const db = open();
  const now = Date.now();
  db.exec("BEGIN IMMEDIATE");
  try {
    for (const m of MACHINES) putMachine(db, m, now, seeded.build);
    db.prepare(
      "UPDATE settings SET phone_holder = ?, phone_user = 0 WHERE id = 1",
    ).run(id("c", PHONE_THREAD));
    for (const t of seeded.threads) {
      const spec = THREADS.find((x) => id("c", x.n) === t.id);
      db.prepare("DELETE FROM events WHERE thread = ? AND seq > ?").run(
        t.id,
        t.last_seq,
      );
      db.prepare(
        "UPDATE threads SET status = ?, last_seq = ?, updated_at = ? WHERE id = ?",
      ).run(t.status, t.last_seq, now - spec.ago, t.id);
    }
    db.exec("COMMIT");
  } catch (e) {
    db.exec("ROLLBACK");
    throw e;
  }
}

const isManager = (t) => !!PROJECTS.find((p) => p.n === t.project)?.trusted;

function routes() {
  const list = ["#/", "#/new", "#/new-manager", "#/new-project", "#/usage"];
  for (const page of [
    "general",
    "accounts",
    "agents",
    "threads",
    "machines",
    "hub",
  ])
    list.push(`#/settings/${page}`);
  for (const p of PROJECTS)
    if (!p.trusted) list.push(`#/project/${id("b", p.n)}`);
  for (const t of THREADS)
    if (isManager(t)) list.push(`#/manager/${id("c", t.n)}`);
  for (const t of THREADS) if (!t.hidden) list.push(`#/t/${id("c", t.n)}`);
  return list;
}

function printSeeded() {
  const machine = (p) =>
    p.machine ? MACHINES.find((m) => m.n === p.machine).status : "none";
  console.log("seeded projects (machine state, page):");
  for (const p of PROJECTS.filter((p) => !p.trusted))
    console.log(
      `  ${p.name.padEnd(11)} ${(p.paired ? "paired " : "") + machine(p)}`.padEnd(
        34,
      ) + `${APP}/#/project/${id("b", p.n)}`,
    );
  console.log("seeded threads (status, page):");
  for (const t of THREADS) {
    const asking = t.turns.find((x) => "request" in x);
    const card =
      asking && "request" in asking
        ? asking.request.type.replace("_", " ")
        : undefined;
    const marks = [
      t.pinned && "pinned",
      t.settled && "settled",
      t.hidden && "trashed",
      card && `${card} card`,
      t.startedBy && "started by another",
    ].filter(Boolean);
    console.log(
      `  ${t.title.slice(0, 34).padEnd(35)}${(t.status + (marks.length ? ` (${marks.join(", ")})` : "")).padEnd(32)}${APP}/#/t/${id("c", t.n)}`,
    );
  }
}

async function status() {
  const s = await snapshot();
  const byProject = {};
  for (const t of s.threads) {
    if (t.hidden_at) continue;
    const c = (byProject[t.project] ??= {});
    c[t.status] = (c[t.status] ?? 0) + 1;
  }
  console.log("projects:");
  for (const p of s.projects) {
    const m = p.default_machine
      ? s.machines.find((x) => x.id === p.default_machine)
      : s.machines
          .filter((x) => x.project === p.id && x.status !== "destroyed")
          .sort((a, b) => b.created_at - a.created_at)[0];
    const counts = Object.entries(byProject[p.id] ?? {})
      .map(([k, v]) => `${v} ${k}`)
      .join(", ");
    console.log(
      `  ${p.name.padEnd(12)} ${(m ? `${m.name} ${m.status}` : "no machine").padEnd(34)} ${counts || "no threads"}`,
    );
  }
}

try {
  switch (command) {
    case "call": {
      const [op, json = "{}", field] = rest;
      const reply = await call({ ...JSON.parse(json), op } as AppCall);
      console.log(field ? reply[field] : JSON.stringify(reply));
      break;
    }
    case "snapshot":
      console.log(JSON.stringify(await snapshot()));
      break;
    case "wait-machine": {
      const [name] = rest;
      const m = await waitFor(`${name} to connect`, async () =>
        (await snapshot()).machines.find(
          (x) => x.name === name && x.status === "connected",
        ),
      );
      console.log(m.id);
      break;
    }
    case "wait-thread": {
      const [thread, want] = rest;
      await waitFor(`thread ${thread} to be ${want}`, async () =>
        (await snapshot()).threads.find(
          (x) => x.id === thread && x.status === want,
        ),
      );
      break;
    }
    case "seed":
      await seed();
      break;
    case "reset-machines":
      resetMachines();
      break;
    case "routes":
      console.log(routes().join("\n"));
      break;
    case "status":
      await status();
      break;
    case "keywords":
      console.log(`send it: ${keywordList()}; ${ANYTHING_ELSE}`);
      break;
    default:
      console.error(`unknown command ${command}`);
      process.exit(2);
  }
} catch (e) {
  console.error(e.message);
  process.exit(1);
}
