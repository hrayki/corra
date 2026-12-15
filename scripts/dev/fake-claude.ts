#!/usr/bin/env node
import { createInterface } from "node:readline";
import { randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { ANYTHING_ELSE, keywordIn, keywordList } from "./keywords.ts";

const VERSION = "2.1.330 (Claude Code)";
const FLAGS = {
  "-p": 0,
  "--print": 0,
  "--verbose": 0,
  "--include-partial-messages": 0,
  "--fork-session": 0,
  "--allow-dangerously-skip-permissions": 0,
  "--disable-slash-commands": 0,
  "--no-session-persistence": 0,
  "--strict-mcp-config": 0,
  "--version": 0,
  "-v": 0,
  "--output-format": 1,
  "--input-format": 1,
  "--permission-prompt-tool": 1,
  "--thinking": 1,
  "--thinking-display": 1,
  "--session-id": 1,
  "--resume": 1,
  "--resume-session-at": 1,
  "--model": 1,
  "--effort": 1,
  "--permission-mode": 1,
  "--append-system-prompt": 1,
  "--allowedTools": 1,
  "--tools": 1,
  "--setting-sources": 1,
  "--settings": 1,
  "--add-dir": "many",
  "--mcp-config": "many",
};

function parseArgs(argv) {
  const flags = new Map();
  const positional = [];
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith("-") || a === "-") {
      positional.push(a);
      continue;
    }
    const [name, inline] = a.includes("=")
      ? [a.slice(0, a.indexOf("=")), a.slice(a.indexOf("=") + 1)]
      : [a, undefined];
    const arity = FLAGS[name];
    if (arity === undefined) {
      process.stderr.write(`error: unknown option '${name}'\n`);
      process.exit(1);
    }
    if (arity === 0) flags.set(name, true);
    else if (inline !== undefined) flags.set(name, inline);
    else if (arity === 1) flags.set(name, argv[++i] ?? "");
    else {
      const values = [];
      while (i + 1 < argv.length && !argv[i + 1].startsWith("-"))
        values.push(argv[++i]);
      flags.set(name, values);
    }
  }
  return { flags, positional };
}

const { flags, positional } = parseArgs(process.argv.slice(2));
if (flags.has("--version") || flags.has("-v")) {
  process.stdout.write(VERSION + "\n");
  process.exit(0);
}

async function setupToken() {
  const words = (col, text, sgr = "") =>
    text
      .split(" ")
      .map((w, i, all) => {
        const at = col + all.slice(0, i).join(" ").length + (i ? 1 : 0);
        return `\x1b[${at}G${i === 0 ? sgr : ""}${w}`;
      })
      .join("");
  const grey = (t) => `\x1b[38;5;246m${t}\x1b[39m`;
  const url = `https://claude.ai/oauth/authorize?${randomUUID().replace(/-/g, "")}${randomUUID().slice(0, 12)}`;
  const nl = "\r\n";
  process.stdout.write(
    "\x1b7\x1b[r\x1b8\x1b[?25h\x1b[?25l\x1b[?2004h\x1b[?2031h\x1b[?1004h" +
      `\x1b[38;5;174mWelcome\x1b[9Gto\x1b[12GClaude\x1b[19GCode\x1b[24G${grey(`v${VERSION.split(" ")[0]}`)}${nl}${nl}` +
      `${words(2, "This will guide you through long-lived (1-year) auth token setup for your", "\x1b[1m")}\x1b[22m${nl}` +
      `${words(2, "Claude account. Claude subscription required.", "\x1b[1m")}\x1b[22m${nl}${nl}` +
      `${words(2, "Browser didn't open? Use the URL below to sign in")}\x1b[52G${grey("(c\x1b[55Gto\x1b[58Gcopy)")}${nl}${nl}` +
      `\x1b]8;id=${process.pid}i1;${url}\x07${grey(url)}\x1b]8;;\x07${nl}${nl}` +
      `${words(2, "Paste code here if prompted")}${nl}` +
      `\x1b[2G${grey(">")}\x1b[4G\x1b[7m \x1b[27m${nl}\x1b[3C\x1b[1A`,
  );
  const lines = createInterface({ input: process.stdin });
  const code = await new Promise((resolve) => {
    lines.once("line", resolve);
    lines.once("close", () => resolve(""));
  });
  lines.close();
  if (!String(code).trim() || /^bad\b/i.test(String(code).trim())) {
    process.stdout.write(
      `${nl}\x1b[2G\x1b[31mOAuth error: invalid_grant\x1b[39m${nl}`,
    );
    process.exit(1);
  }
  const token = `sk-ant-oat01-${Buffer.from(randomUUID() + randomUUID() + randomUUID()).toString("base64url")}`;
  process.stdout.write(
    `${nl}\x1b[2G\x1b[32m\u2713\x1b[39m\x1b[4G${words(4, "Long-lived authentication token created").slice("\x1b[4G".length)}${nl}${nl}` +
      `${words(2, "Your OAuth token (valid for 1 year):")}${nl}${nl}` +
      `\x1b[2G${token}${nl}${nl}` +
      `${words(2, "Store this token securely. You won't be able to see it again.")}${nl}${nl}` +
      `${words(2, "Use this token by setting: export CLAUDE_CODE_OAUTH_TOKEN=<token>")}${nl}`,
  );
  process.exit(0);
}

if (positional[0] === "setup-token") await setupToken();

const STEP_MS = Number(process.env.FAKE_STEP_MS || 3000);
const AGENT_MS = Number(process.env.FAKE_AGENT_MS || 20000);
const MODEL = "claude-opus-5-5";
const TOOLS = [
  "Bash",
  "Read",
  "Edit",
  "Write",
  "Grep",
  "Glob",
  "TodoWrite",
  "Agent",
  "AskUserQuestion",
];
const arg = (name) => {
  const v = flags.get(name);
  return typeof v === "string" ? v : undefined;
};
let sessionId = arg("--session-id") || arg("--resume") || randomUUID();
if (flags.has("--fork-session")) sessionId = randomUUID();
let permissionMode = arg("--permission-mode") || "default";
const cwd = process.cwd();
const log = (...a) =>
  process.stderr.write(`[fake-claude ${process.pid}] ${a.join(" ")}\n`);
log("started", JSON.stringify([...flags.keys()]), "cwd", cwd);

if (arg("--output-format") === "json") {
  const prompt = positional.join(" ");
  const message =
    /<message>\n?([\s\S]*?)\n?<\/message>/.exec(prompt)?.[1] ?? prompt;
  const words = message
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 5)
    .join(" ");
  const title = words ? `Scripted: ${words}` : "Scripted thread";
  process.stdout.write(
    JSON.stringify({
      type: "result",
      subtype: "success",
      is_error: false,
      result: title,
      session_id: sessionId,
      num_turns: 1,
      duration_ms: 5,
      total_cost_usd: 0,
      modelUsage: {
        [arg("--model") ?? "claude-haiku-5-5"]: {
          inputTokens: 40,
          outputTokens: 6,
          cacheReadInputTokens: 0,
          cacheCreationInputTokens: 0,
          costUSD: 0,
        },
      },
    }) + "\n",
  );
  process.exit(0);
}

const out = (msg) => process.stdout.write(JSON.stringify(msg) + "\n");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const hex = (n) => randomUUID().replace(/-/g, "").slice(0, n);
const msgId = () => "msg_fake" + hex(20);
const toolId = () => "toolu_fake" + hex(18);
const now = () => new Date().toISOString();
const abs = (p) => path.join(cwd, p);

const slug = cwd.replace(/[^a-zA-Z0-9]/g, "-");
const sessionDir = path.join(
  process.env.CLAUDE_CONFIG_DIR ||
    path.join(process.env.HOME || "/", ".claude"),
  "projects",
  slug,
);
let lastUuid = null;
function transcript(entry) {
  try {
    fs.mkdirSync(sessionDir, { recursive: true });
    const line = {
      parentUuid: lastUuid,
      isSidechain: false,
      cwd,
      sessionId,
      version: VERSION.split(" ")[0],
      timestamp: now(),
      ...entry,
    };
    lastUuid = entry.uuid;
    fs.appendFileSync(
      path.join(sessionDir, `${sessionId}.jsonl`),
      JSON.stringify(line) + "\n",
    );
  } catch (e) {
    log("transcript failed", e.message);
  }
}

const usage = (o = 40) => ({
  input_tokens: 4,
  cache_creation_input_tokens: 512,
  cache_read_input_tokens: 18000,
  output_tokens: o,
  service_tier: "standard",
});

const pending = [];
const wakes = [];
type Answer = {
  behavior?: "allow" | "deny";
  updatedInput?: unknown;
  message?: string;
  interrupt?: boolean;
  mcp_response?: {
    result?: {
      content?: {
        type?: string;
        text?: string;
        mimeType?: string;
        data?: string;
      }[];
      isError?: boolean;
    };
  };
};
const asks = new Map<string, (a: Answer) => void>();
let current = null;
let interrupted = false;
let wake = null;

function textOf(m) {
  const c = m.message?.content;
  if (typeof c === "string") return c;
  return (c || [])
    .filter((p) => p.type === "text")
    .map((p) => p.text)
    .join("\n");
}

function lifecycle(uuid, state) {
  out({
    type: "command_lifecycle",
    command_uuid: uuid,
    state,
    session_id: sessionId,
    uuid: randomUUID(),
  });
}

function ctl(id, response = {}) {
  out({
    type: "control_response",
    response: { subtype: "success", request_id: id, response },
  });
}

const EFFORTS = ["low", "medium", "high", "xhigh", "max"];
const MODELS = [
  {
    value: "default",
    displayName: "Default (recommended)",
    description: "Scripted Opus",
    resolvedModel: MODEL,
    supportedEffortLevels: EFFORTS,
    supportsEffort: true,
    supportsAutoMode: true,
  },
  {
    value: "opus",
    displayName: "Opus",
    description: "Scripted Opus",
    resolvedModel: MODEL,
    supportedEffortLevels: EFFORTS,
    supportsEffort: true,
    supportsAutoMode: true,
  },
  {
    value: "haiku",
    displayName: "Haiku",
    description: "Scripted Haiku",
    resolvedModel: "claude-haiku-5-5",
    supportedEffortLevels: ["low", "medium", "high"],
    supportsEffort: true,
    supportsAutoMode: true,
  },
];

function onControl(m) {
  const r = m.request || {};
  switch (r.subtype) {
    case "initialize":
      return ctl(m.request_id, {
        models: MODELS,
        commands: [],
        agents: [],
        current_permission_mode: permissionMode,
        claude_code_version: VERSION.split(" ")[0],
        pid: process.pid,
      });
    case "interrupt": {
      interrupted = true;
      const cancelled = r.cancel_queued
        ? pending.splice(0).map((p) => p.uuid)
        : [];
      for (const u of cancelled) lifecycle(u, "cancelled");
      ctl(m.request_id, { cancelled, still_queued: [] });
      for (const answer of asks.values())
        answer({ behavior: "deny", message: "Interrupted.", interrupt: true });
      asks.clear();
      wake?.();
      return;
    }
    case "set_permission_mode":
      permissionMode = r.mode || permissionMode;
      return ctl(m.request_id);
    case "stop_task":
      return stopAgent(r.task_id, m.request_id);
    default:
      return ctl(m.request_id);
  }
}

function onControlResponse(m) {
  const id = m.response?.request_id;
  const answer = asks.get(id);
  if (!answer) return;
  asks.delete(id);
  answer(
    m.response?.response || {
      behavior: "deny",
      message: m.response?.error || "No answer.",
    },
  );
}

function ask(tool, input, toolUseId, suggestions) {
  const id = randomUUID();
  out({
    type: "control_request",
    request_id: id,
    request: {
      subtype: "can_use_tool",
      tool_name: tool,
      display_name: tool,
      input,
      tool_use_id: toolUseId,
      ...(suggestions ? { permission_suggestions: suggestions } : {}),
    },
  });
  return new Promise<Answer>((resolve) => asks.set(id, resolve));
}

function callCorra(name, args) {
  const id = randomUUID();
  out({
    type: "control_request",
    request_id: id,
    request: {
      subtype: "mcp_message",
      server_name: "corra",
      message: {
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name, arguments: args },
      },
    },
  });
  return new Promise((resolve) =>
    asks.set(id, (r) => {
      const result = r?.mcp_response?.result;
      const blocks = result?.content || [];
      const text =
        blocks
          .filter((c) => c.type === "text")
          .map((c) => c.text)
          .join("\n") ||
        r?.message ||
        "No answer.";
      const images = blocks
        .filter((c) => c.type === "image")
        .map((c) => ({
          type: "image",
          source: { type: "base64", media_type: c.mimeType, data: c.data },
        }));
      resolve({ ok: !!result && !result.isError, text, images });
    }),
  );
}

async function pause(ms) {
  if (interrupted) return;
  await new Promise<void>((resolve) => {
    const t = setTimeout(resolve, ms);
    wake = () => {
      clearTimeout(t);
      resolve();
    };
  });
  wake = null;
}

function numbered(text) {
  return text
    .split("\n")
    .map((l, i) => `${String(i + 1).padStart(6)}\t${l}`)
    .join("\n");
}

function run(cmd, argv) {
  try {
    return {
      ok: true,
      text: execFileSync(cmd, argv, {
        cwd,
        encoding: "utf8",
        timeout: 10000,
        stdio: ["ignore", "pipe", "pipe"],
      }).trimEnd(),
    };
  } catch (e) {
    return {
      ok: false,
      text: ((e.stdout || "") + (e.stderr || "") || e.message).trimEnd(),
    };
  }
}

function readFile(rel) {
  try {
    return {
      ok: true,
      text: numbered(fs.readFileSync(abs(rel), "utf8").trimEnd()),
    };
  } catch (e) {
    return { ok: false, text: `<tool_use_error>${e.message}</tool_use_error>` };
  }
}

const STEPS = [
  {
    name: "Bash",
    input: {
      command: "git -C app log --oneline -3",
      description: "Show recent commits in app",
    },
    exec: () => run("git", ["-C", "app", "log", "--oneline", "-3"]),
  },
  {
    name: "Read",
    input: { file_path: abs("app/README.md") },
    exec: () => readFile("app/README.md"),
  },
  {
    name: "Bash",
    input: { command: "ls app/web/src/ui", description: "List UI components" },
    exec: () => run("ls", ["app/web/src/ui"]),
  },
  {
    name: "Read",
    input: { file_path: abs("app/web/src/ui/Sidebar.tsx") },
    exec: () => readFile("app/web/src/ui/Sidebar.tsx"),
  },
  {
    name: "Grep",
    input: {
      pattern: "Sidebar",
      path: cwd,
      output_mode: "content",
      "-n": true,
    },
    exec: () => run("grep", ["-rn", "--exclude-dir=.git", "Sidebar", "."]),
  },
  {
    name: "Read",
    input: { file_path: abs("app/src/main.rs") },
    exec: () => readFile("app/src/main.rs"),
  },
  {
    name: "Bash",
    input: { command: "cat lib/README.md", description: "Read the lib README" },
    exec: () => run("cat", ["lib/README.md"]),
  },
  {
    name: "Glob",
    input: { pattern: "**/*.md" },
    exec: () =>
      run("find", [".", "-name", "*.md", "-not", "-path", "*/.git/*"]),
  },
];

const QUESTIONS = [
  {
    question: "Which layout should the project page use?",
    header: "Layout",
    multiSelect: false,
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
  },
  {
    question: "Which checks should run before I push?",
    header: "Checks",
    multiSelect: true,
    options: [
      { label: "cargo clippy" },
      { label: "pnpm build" },
      { label: "pnpm test" },
    ],
  },
];

const QUESTION_STEP = {
  name: "AskUserQuestion",
  input: { questions: QUESTIONS },
  ask: true,
  exec: (input) => {
    const answers = input.answers || {};
    const pairs = QUESTIONS.map(
      (q) => `"${q.question}"="${answers[q.question] ?? ""}"`,
    ).join(", ");
    return {
      ok: true,
      text: `User has answered your questions: ${pairs}. You can now continue with the user's answers in mind.`,
    };
  },
};

const NOTES = "NOTES.md";
const WRITE_STEP = {
  name: "Write",
  input: {
    file_path: abs(NOTES),
    content:
      "# Notes\n\nWritten by the scripted Claude after you approved it.\n",
  },
  ask: () => !["bypassPermissions", "acceptEdits"].includes(permissionMode),
  suggestions: [
    { type: "setMode", mode: "acceptEdits", destination: "session" },
  ],
  exec: (input) => {
    try {
      fs.writeFileSync(input.file_path, input.content);
      return {
        ok: true,
        text: `File created successfully at: ${input.file_path}`,
      };
    } catch (e) {
      return {
        ok: false,
        text: `<tool_use_error>${e.message}</tool_use_error>`,
      };
    }
  },
};

function assistant(id, content, extra = {}) {
  const uuid = randomUUID();
  const message = {
    id,
    type: "message",
    role: "assistant",
    model: MODEL,
    content,
    stop_reason: null,
    stop_sequence: null,
    usage: usage(),
  };
  out({
    type: "assistant",
    message,
    parent_tool_use_id: null,
    session_id: sessionId,
    uuid,
    timestamp: now(),
    ...extra,
  });
  transcript({ type: "assistant", uuid, message });
  return uuid;
}

function stream(event) {
  out({
    type: "stream_event",
    event,
    session_id: sessionId,
    parent_tool_use_id: null,
    uuid: randomUUID(),
  });
}

async function streamText(text, uuids) {
  const id = msgId();
  stream({
    type: "message_start",
    message: {
      id,
      type: "message",
      role: "assistant",
      model: MODEL,
      content: [],
      usage: usage(1),
    },
  });
  stream({
    type: "content_block_start",
    index: 0,
    content_block: { type: "text", text: "" },
  });
  const chunks = text.match(/[\s\S]{1,24}/g) || [];
  for (const c of chunks) {
    if (interrupted) break;
    stream({
      type: "content_block_delta",
      index: 0,
      delta: { type: "text_delta", text: c },
    });
    await sleep(
      Math.max(20, Math.floor(STEP_MS / 3 / Math.max(1, chunks.length))),
    );
  }
  if (interrupted) return;
  assistant(
    id,
    [{ type: "text", text }],
    uuids ? { user_message_uuids: uuids } : {},
  );
  stream({ type: "content_block_stop", index: 0 });
  stream({
    type: "message_delta",
    delta: { stop_reason: "end_turn", stop_sequence: null },
    usage: usage(),
  });
  stream({ type: "message_stop" });
}

function toolResult(tid, name, r, interruptedNow) {
  const uuid = randomUUID();
  const message = {
    role: "user",
    content: [
      {
        type: "tool_result",
        tool_use_id: tid,
        content: r.images?.length
          ? [{ type: "text", text: r.text }, ...r.images]
          : r.text || `(${name} completed with no output)`,
        is_error: !r.ok,
      },
    ],
  };
  out({
    type: "user",
    message,
    parent_tool_use_id: null,
    session_id: sessionId,
    uuid,
    timestamp: now(),
    tool_result_meta: [
      {
        id: tid,
        permission_decision: {
          decision: "accept",
          reason_type: "mode",
          source: "config",
        },
      },
    ],
    tool_use_result:
      name === "Bash"
        ? {
            stdout: r.ok ? r.text : "",
            stderr: r.ok ? "" : r.text,
            interrupted: interruptedNow,
            isImage: false,
          }
        : { type: "text" },
  });
  transcript({ type: "user", uuid, message });
}

async function toolStep(step, uuids) {
  const id = msgId();
  const tid = toolId();
  stream({
    type: "message_start",
    message: {
      id,
      type: "message",
      role: "assistant",
      model: MODEL,
      content: [],
      usage: usage(1),
    },
  });
  stream({
    type: "content_block_start",
    index: 0,
    content_block: { type: "tool_use", id: tid, name: step.name, input: {} },
  });
  for (const part of JSON.stringify(step.input).match(/[\s\S]{1,16}/g) || []) {
    stream({
      type: "content_block_delta",
      index: 0,
      delta: { type: "input_json_delta", partial_json: part },
    });
    await sleep(40);
  }
  assistant(
    id,
    [{ type: "tool_use", id: tid, name: step.name, input: step.input }],
    { user_message_uuids: uuids },
  );
  stream({ type: "content_block_stop", index: 0 });
  stream({
    type: "message_delta",
    delta: { stop_reason: "tool_use", stop_sequence: null },
    usage: usage(),
  });
  stream({ type: "message_stop" });
  let input = step.input;
  let denied = null;
  if (step.ask === true || (typeof step.ask === "function" && step.ask())) {
    const answer = await ask(step.name, step.input, tid, step.suggestions);
    if (answer.behavior === "allow") input = answer.updatedInput || step.input;
    else denied = answer;
    if (answer.interrupt) interrupted = true;
  } else {
    await pause(Math.floor((STEP_MS * 2) / 3));
  }
  let r;
  if (interrupted)
    r = { ok: false, text: "[Request interrupted by user for tool use]" };
  else if (denied)
    r = {
      ok: false,
      text:
        denied.message ||
        "The user doesn't want to proceed with this tool use.",
    };
  else r = await step.exec(input);
  toolResult(tid, step.name, r, interrupted);
  await pause(Math.floor(STEP_MS / 3));
  return { ok: !interrupted && !denied && r.ok, input, text: r.text };
}

const agents = new Map();

const commands = new Map();

function runningTasks() {
  return [
    ...[...agents.values()].map((a) => ({
      description: a.description,
      run_id: a.runId,
      subagent_type: a.subagentType,
      task_id: a.taskId,
      task_type: "local_agent",
    })),
    ...[...commands.values()].map((c) => ({
      description: c.description,
      task_id: c.taskId,
      task_type: "local_bash",
    })),
  ];
}

async function commandStep() {
  const tid = toolId();
  const input = {
    command: `sleep ${Math.round(AGENT_MS / 1000)} && echo deployed`,
    description: "Wait for the deploy",
    run_in_background: true,
  };
  assistant(msgId(), [
    {
      caller: { type: "direct" },
      id: tid,
      input,
      name: "Bash",
      type: "tool_use",
    },
  ]);
  const c = { taskId: "b" + hex(8), description: input.description };
  commands.set(c.taskId, c);
  sys("background_tasks_changed", { tasks: runningTasks() });
  sys("task_started", {
    description: c.description,
    is_backgrounded: true,
    task_id: c.taskId,
    task_type: "local_bash",
    tool_use_id: tid,
  });
  toolResult(
    tid,
    "Bash",
    { ok: true, text: `Command running in background with ID: ${c.taskId}.` },
    false,
  );
  setTimeout(() => {
    commands.delete(c.taskId);
    sys("task_notification", {
      status: "completed",
      summary: `Background command "${c.description}" completed (exit code 0)`,
      task_id: c.taskId,
      tool_use_id: tid,
    });
    sys("background_tasks_changed", { tasks: runningTasks() });
    queueWake({ runId: c.taskId }, "The deploy finished.");
  }, AGENT_MS);
  await pause(Math.floor(STEP_MS / 3));
}

function sys(subtype, fields) {
  out({
    ...fields,
    session_id: sessionId,
    subtype,
    type: "system",
    uuid: randomUUID(),
  });
}

function subOut(a, type, message) {
  const extra =
    type === "user"
      ? {
          tool_result_meta: message.content
            .filter((c) => c.type === "tool_result")
            .map((c) => ({
              id: c.tool_use_id,
              permission_decision: {
                decision: "accept",
                reason_type: "mode",
                source: "config",
              },
            })),
        }
      : {};
  out({
    agent_id: a.taskId,
    message,
    parent_tool_use_id: a.toolUseId,
    session_id: sessionId,
    subagent_type: a.subagentType,
    task_description: a.description,
    timestamp: now(),
    type,
    uuid: randomUUID(),
    ...extra,
  });
}

function agentTimeline(a) {
  const files = ["app/README.md", "lib/README.md"];
  const plan = [
    [0.1, 0.25],
    [0.3, 0.6],
  ];
  let toolUses = 0;
  const at = (frac, fn) =>
    a.timers.push(setTimeout(fn, Math.floor(AGENT_MS * frac)));
  files.forEach((rel, i) => {
    const tid = toolId();
    at(plan[i][0], () => {
      toolUses++;
      subOut(a, "assistant", {
        container: null,
        content: [
          {
            caller: { type: "direct" },
            id: tid,
            input: { file_path: abs(rel) },
            name: "Read",
            type: "tool_use",
          },
        ],
        context_management: null,
        id: msgId(),
        model: MODEL,
        role: "assistant",
        stop_reason: null,
        stop_sequence: null,
        type: "message",
        usage: usage(17),
      });
      sys("task_progress", {
        description: `Reading ${rel}`,
        last_tool_name: "Read",
        run_id: a.runId,
        subagent_type: a.subagentType,
        task_id: a.taskId,
        tool_use_id: a.toolUseId,
        usage: {
          duration_ms: Date.now() - a.started,
          tool_uses: toolUses,
          total_tokens: 10136 + toolUses * 200,
        },
      });
    });
    at(plan[i][1], () =>
      subOut(a, "user", {
        content: [
          {
            content: readFile(rel).text,
            is_error: false,
            tool_use_id: tid,
            type: "tool_result",
          },
        ],
        role: "user",
      }),
    );
  });
  at(0.95, () =>
    subOut(a, "assistant", {
      container: null,
      content: [{ text: a.summary, type: "text" }],
      context_management: null,
      id: msgId(),
      model: MODEL,
      role: "assistant",
      stop_reason: null,
      stop_sequence: null,
      type: "message",
      usage: usage(8),
    }),
  );
  at(1, () => {
    finishAgent(a, "completed");
    queueWake(
      a,
      `The background agent finished checking the README files: ${a.summary}`,
    );
  });
}

function finishAgent(a, status) {
  for (const t of a.timers) clearTimeout(t);
  if (!agents.delete(a.taskId)) return;
  sys("task_updated", {
    patch: {
      end_time: Date.now(),
      status: status === "completed" ? "completed" : "killed",
    },
    run_id: a.runId,
    task_id: a.taskId,
  });
  const note = {
    output_file: a.outputFile,
    run_id: a.runId,
    status,
    summary: status === "completed" ? a.summary : a.description,
    task_id: a.taskId,
    tool_use_id: a.toolUseId,
  };
  if (status === "completed")
    Object.assign(note, {
      summary_is_report: true,
      usage: {
        duration_ms: Date.now() - a.started,
        tool_uses: 2,
        total_tokens: 10837,
      },
    });
  sys("task_notification", note);
  sys("background_tasks_changed", { tasks: runningTasks() });
  log("background agent", a.taskId, status);
}

function stopAgent(taskId, requestId) {
  const a = agents.get(taskId);
  if (!a) return ctl(requestId);
  finishAgent(a, "stopped");
  ctl(requestId);
  subOut(a, "user", {
    content: [{ text: "[Request interrupted by user]", type: "text" }],
    role: "user",
  });
  queueWake(
    a,
    "Stopped the background agent that was checking the README files.",
  );
}

function queueWake(a, text) {
  wakes.push({ runId: a.runId, text });
  worker();
}

async function agentStep() {
  const id = msgId();
  const tid = toolId();
  const input = {
    description: "Check the README files",
    subagent_type: "general-purpose",
    prompt:
      "Read app/README.md and lib/README.md in the project folder and report in one sentence what each repo is for. Do nothing else.",
    run_in_background: true,
  };
  stream({
    type: "message_start",
    message: {
      id,
      type: "message",
      role: "assistant",
      model: MODEL,
      content: [],
      usage: usage(1),
    },
  });
  stream({
    type: "content_block_start",
    index: 0,
    content_block: {
      caller: { type: "direct" },
      id: tid,
      input: {},
      name: "Agent",
      type: "tool_use",
    },
  });
  for (const part of JSON.stringify(input).match(/[\s\S]{1,24}/g) || []) {
    stream({
      type: "content_block_delta",
      index: 0,
      delta: { type: "input_json_delta", partial_json: part },
    });
    await sleep(30);
  }
  assistant(id, [
    {
      caller: { type: "direct" },
      id: tid,
      input,
      name: "Agent",
      type: "tool_use",
    },
  ]);
  stream({ type: "content_block_stop", index: 0 });
  const a = {
    taskId: "a" + hex(16),
    runId: `0m${hex(7)}-${hex(8)}`,
    toolUseId: tid,
    description: input.description,
    subagentType: input.subagent_type,
    prompt: input.prompt,
    started: Date.now(),
    timers: [],
    summary:
      "app is the demo app (UI in web/src/ui/, server in src/main.rs); lib holds shared helpers. Both READMEs are one paragraph.",
    outputFile: "",
  };
  a.outputFile = `/tmp/claude-0/${slug}/${sessionId}/tasks/${a.taskId}.output`;
  agents.set(a.taskId, a);
  sys("background_tasks_changed", { tasks: runningTasks() });
  sys("task_started", {
    description: a.description,
    is_backgrounded: true,
    prompt: a.prompt,
    run_id: a.runId,
    spawn_depth: 1,
    subagent_type: a.subagentType,
    task_id: a.taskId,
    task_type: "local_agent",
    tool_use_id: tid,
  });
  const launched =
    "Async agent launched successfully.\n" +
    `agentId: ${a.taskId} (internal ID - do not mention to user.)\n` +
    "The agent is working in the background. You will be notified automatically when it completes.\n" +
    `output_file: ${a.outputFile}`;
  const uuid = randomUUID();
  const message = {
    content: [
      {
        content: [{ text: launched, type: "text" }],
        tool_use_id: tid,
        type: "tool_result",
      },
    ],
    role: "user",
  };
  out({
    message,
    parent_tool_use_id: null,
    session_id: sessionId,
    timestamp: now(),
    tool_result_meta: [
      {
        id: tid,
        permission_decision: {
          decision: "accept",
          reason_type: "mode",
          source: "config",
        },
      },
    ],
    tool_use_result: {
      agentId: a.taskId,
      canContinueAgent: true,
      canReadOutputFile: true,
      description: a.description,
      isAsync: true,
      outputFile: a.outputFile,
      prompt: a.prompt,
      resolvedModel: MODEL,
      status: "async_launched",
    },
    type: "user",
    uuid,
  });
  transcript({ type: "user", uuid, message });
  stream({
    type: "message_delta",
    delta: { stop_reason: "tool_use", stop_sequence: null },
    usage: usage(),
  });
  stream({ type: "message_stop" });
  agentTimeline(a);
  log("background agent", a.taskId, "started for", tid);
  await pause(Math.floor(STEP_MS / 3));
}

function init(uuids) {
  out({
    type: "system",
    subtype: "init",
    cwd,
    session_id: sessionId,
    tools: TOOLS,
    mcp_servers: [],
    model: MODEL,
    permissionMode,
    slash_commands: ["compact", "context", "review"],
    apiKeySource: "none",
    claude_code_version: VERSION.split(" ")[0],
    output_style: "default",
    user_message_uuids: uuids,
    uuid: randomUUID(),
  });
}

function result(fields, started, uuids) {
  out({
    type: "result",
    session_id: sessionId,
    duration_ms: Date.now() - started,
    duration_api_ms: Math.floor((Date.now() - started) / 3),
    num_turns: 1,
    total_cost_usd: 0.0123,
    usage: usage(400),
    modelUsage: {
      [MODEL]: {
        inputTokens: 40,
        outputTokens: 400,
        cacheReadInputTokens: 18000,
        cacheCreationInputTokens: 512,
        contextWindow: 1000000,
        costUSD: 0.0123,
      },
    },
    model_usage_since_last_result: {
      [MODEL]: {
        inputTokens: 40,
        outputTokens: 400,
        cacheReadInputTokens: 18000,
        cacheCreationInputTokens: 512,
        contextWindow: 1000000,
        costUSD: 0.0123,
      },
    },
    permission_denials: [],
    user_message_uuids: uuids,
    uuid: randomUUID(),
    ...fields,
  });
}

async function runWake(w) {
  interrupted = false;
  const started = Date.now();
  init(null);
  await streamText(w.text, null);
  result(
    {
      subtype: "success",
      is_error: false,
      terminal_reason: "completed",
      stop_reason: "end_turn",
      result: w.text,
      origin: {
        kind: "task-notification",
        producer: "session-task",
        runId: w.runId,
      },
    },
    started,
    null,
  );
}

const FINAL =
  "Done. I looked through both repos.\n\n" +
  "- The sidebar component is in `web/src/ui/Sidebar.tsx:42`, where `Sidebar` renders the project list.\n" +
  "- `Sidebar.tsx` is the only file that defines it; `src/main.rs` just prints a greeting.\n" +
  "- `README.md` in each repo says what it is (`app` and `lib`).\n\n" +
  "Nothing needed changing.";

function absorb(turn) {
  while (pending.length) {
    const p = pending.shift();
    lifecycle(p.uuid, "started");
    turn.uuids.push(p.uuid);
    turn.folded.push(p);
  }
}

async function steps(turn, list) {
  let last;
  for (const step of list) {
    if (interrupted) break;
    absorb(turn);
    last =
      step === "agent"
        ? await agentStep()
        : step === "wait"
          ? await commandStep()
          : await toolStep(step, turn.uuids);
  }
  absorb(turn);
  return last;
}

async function compact() {
  const at = Date.now();
  out({
    type: "system",
    subtype: "status",
    status: "compacting",
    session_id: sessionId,
    uuid: randomUUID(),
  });
  await pause(STEP_MS);
  out({
    type: "system",
    subtype: "compact_boundary",
    session_id: sessionId,
    uuid: randomUUID(),
    compact_metadata: {
      trigger: "manual",
      pre_tokens: 18516,
      post_tokens: 4210,
      duration_ms: Date.now() - at,
    },
  });
  out({
    type: "system",
    subtype: "status",
    status: null,
    session_id: sessionId,
    uuid: randomUUID(),
  });
  return null;
}

async function script(text, turn) {
  const k = keywordIn(text);
  if (k?.word === "echo TEXT") return k.parts[0];
  if (k?.word === "mcp TOOL JSON") {
    const [tool, raw] = k.parts;
    let args;
    try {
      args = JSON.parse(raw || "{}");
    } catch (e) {
      return `Couldn't read the tool's arguments as JSON: ${e.message}`;
    }
    const r = await steps(turn, [
      {
        name: `mcp__corra__${tool}`,
        input: args,
        exec: () => callCorra(tool, args),
      },
    ]);
    return r
      ? `${r.ok ? "The tool answered" : "The tool failed"}:\n\n\`\`\`json\n${r.text}\n\`\`\``
      : "Stopped before the tool answered.";
  }
  if (k?.word === "/compact") return compact();
  if (k?.word === "quick") {
    return `Quick reply from the scripted Claude in ${cwd}. Words that change what it does: ${keywordList()}; ${ANYTHING_ELSE}.`;
  }
  if (k?.word === "question") {
    await streamText("I need two decisions before I go on.", turn.uuids);
    const r = await steps(turn, [STEPS[1], QUESTION_STEP]);
    if (!r?.ok) return "Okay, I left the project page as it is.";
    const a = r.input.answers || {};
    return `Going with **${a[QUESTIONS[0].question] || "no layout"}**, and before pushing I'll run ${a[QUESTIONS[1].question] || "no checks"}.`;
  }
  if (k?.word === "approve") {
    await streamText(
      `I'll write a short ${NOTES} in the project folder.`,
      turn.uuids,
    );
    const r = await steps(turn, [STEPS[0], WRITE_STEP]);
    return r?.ok
      ? `Wrote \`${NOTES}\`; it shows in the Changes panel.`
      : `Okay, I didn't write \`${NOTES}\`.`;
  }
  if (k?.word === "wait") {
    await streamText(
      "I'll start the deploy and wait for it in the background.",
      turn.uuids,
    );
    await steps(turn, [STEPS[0], "wait"]);
    return "The deploy is running in the background; I will look again when it finishes.";
  }
  if (k?.word === "agent") {
    await streamText(
      "I'll look around and start a background agent on the README files.",
      turn.uuids,
    );
    await steps(turn, [STEPS[0], STEPS[2], "agent", STEPS[3], STEPS[5]]);
    return "A background agent is checking the README files; it will report when it finishes.\n\nMeanwhile: the sidebar is in `web/src/ui/Sidebar.tsx:42` and `src/main.rs` only prints a greeting.";
  }
  await streamText("I'll look through the project's repos first.", turn.uuids);
  await steps(turn, STEPS);
  if (!turn.folded.length) return FINAL;
  return (
    `Read your message${turn.folded.length > 1 ? "s" : ""} sent mid-turn: ${turn.folded.map((p) => `"${textOf(p)}"`).join(", ")}.\n\n` +
    FINAL
  );
}

async function runTurn(first) {
  interrupted = false;
  const turn = { uuids: [first.uuid], folded: [] };
  const started = Date.now();
  lifecycle(first.uuid, "started");
  init([first.uuid]);
  transcript({ type: "user", uuid: first.uuid, message: first.message });
  const final = await script(textOf(first), turn);
  if (!interrupted && final !== null) await streamText(final, turn.uuids);
  for (const p of turn.folded) lifecycle(p.uuid, "completed");
  if (interrupted) {
    result(
      {
        subtype: "error_during_execution",
        is_error: true,
        terminal_reason: "aborted_tools",
        errors: ["interrupted"],
      },
      started,
      turn.uuids,
    );
    lifecycle(first.uuid, "cancelled");
  } else {
    result(
      {
        subtype: "success",
        is_error: false,
        terminal_reason: "completed",
        stop_reason: "end_turn",
        result: final ?? "",
      },
      started,
      turn.uuids,
    );
    lifecycle(first.uuid, "completed");
  }
  interrupted = false;
}

async function worker() {
  if (current) return;
  while (pending.length || wakes.length) {
    current = pending.length
      ? runTurn(pending.shift())
      : runWake(wakes.shift());
    try {
      await current;
    } catch (e) {
      log("turn failed", e.stack || e.message);
    }
    current = null;
  }
}

const rl = createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let m;
  try {
    m = JSON.parse(line);
  } catch {
    return log("bad json", line.slice(0, 200));
  }
  if (m.type === "control_request") return onControl(m);
  if (m.type === "control_response") return onControlResponse(m);
  if (m.type === "user") {
    const uuid = m.uuid || randomUUID();
    pending.push({ uuid, message: m.message });
    lifecycle(uuid, "queued");
    log("user message", uuid, JSON.stringify(textOf(m)).slice(0, 120));
    worker();
  }
});
rl.on("close", async () => {
  log("stdin closed");
  if (current) await current.catch(() => {});
  process.exit(0);
});
