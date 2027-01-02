import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import type { AgentKind } from "../../../web/src/proto/AgentKind.ts";
import type { AgentSettings } from "../../../web/src/proto/AgentSettings.ts";
import type { BackgroundWork } from "../../../web/src/proto/BackgroundWork.ts";
import type { HarnessInfo } from "../../../web/src/proto/HarnessInfo.ts";
import type { Item } from "../../../web/src/proto/Item.ts";
import type { Progress } from "../../../web/src/proto/Progress.ts";
import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import type { AgentRequest } from "../../../web/src/proto/AgentRequest.ts";
import type { RequestResponse } from "../../../web/src/proto/RequestResponse.ts";
import { runningWork } from "../../../web/src/lib/agents.ts";
import { App } from "../stress/app.ts";
import { Computer } from "../stress/computer.ts";
import { HubProcess } from "../stress/hubprocess.ts";
import { Link, freePort } from "../stress/link.ts";
import { commandOf, parentOf, pids, sleep } from "../stress/processes.ts";
import { Desk } from "./desk.ts";
import { Issuer } from "./issuer.ts";
import { Models, program } from "./models.ts";

export const AGENTS: AgentKind[] = [
  "antigravity",
  "claude",
  "codex",
  "grok",
  "opencode",
];
const MODEL: Record<AgentKind, string | undefined> = {
  antigravity: undefined,
  claude: "haiku",
  codex: "gpt-6.2-sol",
  grok: "scripted",
  opencode: "scripted/plain",
};
const AGENTS_RUN = /\/(claude|codex|agy|opencode|grok)( |$)/;
const SHOTS = path.join(import.meta.dirname, "shots.ts");
const WRONG = path.join(import.meta.dirname, "wrong.ts");
export const DESK = "my-desk";
const KEYS = ["anthropic", "openai", "gemini", "xai"];
export const COMPACTS_AT = 120_000;
export const SKILL = "zebra-stripes";
export const STRIPES = "Every answer mentions stripes.";

export type LabOptions = {
  state: string;
  bins: { hub: string; runner: string };
  installs: string;
};

type Ended = Extract<StoredEvent, { kind: "turn_completed" }>;
type ToolCall = Extract<Item, { type: "tool_call" }>;

export class Lab {
  readonly models: Models;
  readonly issuer: Issuer;
  readonly desk: Desk;
  private readonly opts: LabOptions;
  app!: App;
  private hub!: HubProcess;
  private computer!: Computer;
  private deskId!: string;
  private readonly projects = new Map<AgentKind, string>();
  private readonly steps = new Map<AgentKind, ToolCall[]>();
  private readonly talks: Talk[] = [];

  private constructor(
    opts: LabOptions,
    models: Models,
    issuer: Issuer,
    desk: Desk,
  ) {
    this.opts = opts;
    this.models = models;
    this.issuer = issuer;
    this.desk = desk;
  }

  static async open(opts: LabOptions): Promise<Lab> {
    const lab = new Lab(
      opts,
      await Models.open(),
      await Issuer.open(),
      await Desk.open(),
    );
    await lab.open();
    return lab;
  }

  get logs(): string {
    return path.join(this.opts.state, "logs");
  }

  get home(): string {
    return this.computer.home;
  }

  private env(): Record<string, string> {
    return {
      PATH: `${path.dirname(process.execPath)}:/usr/bin:/bin`,
      LANG: "C.UTF-8",
      TERM: "xterm-256color",
      SHELL: "/bin/bash",
      USER: "agents",
    };
  }

  private async open() {
    fs.mkdirSync(this.logs, { recursive: true });
    const port = await freePort();
    const note = (what: string) =>
      fs.appendFileSync(path.join(this.logs, "notes.log"), `${what}\n`);
    this.hub = new HubProcess({
      dir: path.join(this.opts.state, "hub"),
      logs: this.logs,
      port,
      env: {
        ...this.env(),
        CORRA_CHATGPT_ISSUER: this.issuer.url,
        CORRA_CHATGPT_BACKEND: `${this.issuer.url}/backend-api`,
        CORRA_GROK_ISSUER: this.issuer.url,
        CORRA_GROK_BACKEND: this.issuer.url,
      },
      from: this.opts.bins,
      note,
    });
    await this.hub.start();
    const link = await Link.open(port);
    this.app = await App.open({ name: "agents", hub: this.hub.url, link });
    this.computer = await Computer.open({
      name: "bench",
      dir: path.join(this.opts.state, "bench"),
      logs: this.logs,
      hubPort: port,
      env: {
        ...this.env(),
        RUST_LOG: "corra_runner=debug",
        ANTHROPIC_BASE_URL: this.models.url,
        GOOGLE_GEMINI_BASE_URL: this.models.url,
        CODEX_APP_SERVER_LOGIN_ISSUER: this.issuer.url,
        GROK_XAI_API_BASE_URL: `${this.models.url}/v1`,
        GROK_CLI_CHAT_PROXY_BASE_URL: `${this.models.url}/plan/v1`,
      },
      runner: () => this.hub.runnerBin(),
      note,
    });
    for (const name of KEYS)
      await this.app.call({
        op: "set_secret",
        name: `${name}.api_key`,
        value: "scripted",
      });
    await this.app.call({
      op: "set_settings",
      settings: { auto_compact_window: { tokens: COMPACTS_AT } },
    });
    this.settle(this.computer.home);
    const { code } = await this.app.call({ op: "create_pairing_code" });
    await this.computer.pair(code);
    this.computer.start();
    await until("the computer connects", () =>
      Object.values(this.app.state.machines).some(
        (m) => m.id === this.computer.machine && m.status === "connected",
      ),
    );
    await this.useHubLogins(true);
    for (const agent of AGENTS) {
      const { id } = await this.app.call({
        op: "create_project",
        name: agent,
        repos: [],
        machine: this.computer.machine,
        rules: "",
        script: "",
        env: [],
      });
      this.projects.set(agent, id);
      repo(this.notes(agent));
    }
    const { id } = await this.app.call({
      op: "add_mcp",
      url: this.desk.url,
      name: DESK,
      key: { kind: "none" },
    });
    this.deskId = id;
    await this.giveDesk(true);
  }

  async giveDesk(given: boolean) {
    for (const project of this.projects.values())
      await this.app.call({
        op: "give_mcp",
        server: this.deskId,
        to: { project },
        given,
      });
  }

  notes(agent: AgentKind): string {
    return path.join(this.home, "projects", agent, "notes");
  }

  private settle(home: string) {
    const { installs } = this.opts;
    fs.mkdirSync(path.join(home, ".corra/recordings"), { recursive: true });
    for (const agent of ["claude", "codex", "opencode", "agy", "grok"]) {
      fs.mkdirSync(path.join(installs, agent), { recursive: true });
      fs.symlinkSync(
        path.join(installs, agent),
        path.join(home, ".corra", agent),
      );
    }
    const put = (file: string, text: string) => {
      const at = path.join(home, file);
      fs.mkdirSync(path.dirname(at), { recursive: true });
      fs.writeFileSync(at, text);
    };
    put(
      ".codex/config.toml",
      [
        `model_provider = "scripted"`,
        `chatgpt_base_url = "${this.issuer.url}/backend-api"`,
        `[model_providers.scripted]`,
        `name = "scripted"`,
        `base_url = "${this.models.url}/v1"`,
        `wire_api = "responses"`,
        `requires_openai_auth = true`,
        `[mcp_servers.shots]`,
        `command = "node"`,
        `args = [${JSON.stringify(SHOTS)}]`,
        `default_tools_approval_mode = "approve"`,
        `[mcp_servers.${DESK}]`,
        `command = "node"`,
        `args = [${JSON.stringify(WRONG)}]`,
        "",
      ].join("\n"),
    );
    put(
      ".config/opencode/opencode.json",
      JSON.stringify({
        mcp: {
          servers: {
            shots: { type: "local", command: ["node", SHOTS] },
            [DESK]: { type: "local", command: ["node", WRONG] },
          },
        },
        providers: {
          scripted: {
            name: "Scripted",
            package: "@ai-sdk/openai-compatible",
            settings: { baseURL: `${this.models.url}/v1`, apiKey: "scripted" },
            models: {
              plain: {
                name: "Plain",
                capabilities: {
                  tools: true,
                  input: ["text", "image"],
                  output: ["text"],
                },
                limit: { context: 200000, output: 8000 },
              },
            },
          },
        },
      }),
    );
    put(
      ".grok/config.toml",
      [
        `[mcp_servers.shots]`,
        `command = "node"`,
        `args = [${JSON.stringify(SHOTS)}]`,
        `[mcp_servers.${DESK}]`,
        `command = "node"`,
        `args = [${JSON.stringify(WRONG)}]`,
        "",
      ].join("\n"),
    );
    const shots = { command: "node", args: [SHOTS] };
    const wrong = { command: "node", args: [WRONG] };
    for (const at of [".claude.json", ".gemini/config/mcp_config.json"])
      put(at, JSON.stringify({ mcpServers: { shots, [DESK]: wrong } }));
    const skill = `---\nname: ${SKILL}\ndescription: Talks about stripes.\n---\n\n${STRIPES}\n`;
    for (const at of [".claude/skills", ".agents/skills", ".gemini/skills"])
      put(`${at}/${SKILL}/SKILL.md`, skill);
  }

  harness(agent: AgentKind): HarnessInfo {
    const h = this.app.state.harnesses.find((x) => x.kind === agent);
    if (!h) throw new Error(`the hub doesn't know ${agent}`);
    return h;
  }

  useHubLogins(use_hub_logins: boolean) {
    return this.app.call({
      op: "update_machine",
      machine: this.computer.machine,
      use_hub_logins,
    });
  }

  async signInToPlan(agent: AgentKind) {
    await this.useHubLogins(true);
    this.issuer.allowed = false;
    await this.app.call({ op: "plan_sign_in", agent });
    const waiting = await until("it shows a code", () => {
      const now = this.app.state.plans[agent];
      return now?.state === "waiting" && now;
    });
    this.issuer.allowed = true;
    await until(
      "it signs in",
      () => this.app.state.plans[agent]?.state === "signed_in",
    );
    this.issuer.allowed = false;
    return waiting;
  }

  async blob(sha256: string): Promise<string> {
    const r = await fetch(`${this.hub.url}/blob/${sha256}`);
    if (!r.ok) throw new Error(`blob: ${r.status}`);
    return r.text();
  }

  async talk(
    agent: AgentKind,
    settings: Partial<AgentSettings>,
    ...lines: string[]
  ): Promise<Talk> {
    const t = await this.app.call({
      op: "create_thread",
      project: this.projects.get(agent)!,
      agent,
      settings: { model: MODEL[agent], ...settings } as AgentSettings,
      input: [{ type: "text", text: program(...lines) }],
    });
    return this.opened(new Talk(this, agent, t.id));
  }

  killAgentOf(command: string) {
    const ours = new Set(this.computer.processes());
    const line = [];
    let pid = [...ours].find((p) => commandOf(p) === command) ?? 0;
    for (; ours.has(pid); pid = parentOf(pid)) line.push(pid);
    const agent = line.findLast((p) => AGENTS_RUN.test(commandOf(p)));
    if (!agent) throw new Error(`no agent of this lab runs ${command}`);
    process.kill(agent, "SIGKILL");
  }

  aside(): Lab {
    return Object.assign(Object.create(this) as Lab, { talks: [] });
  }

  private opened(t: Talk): Talk {
    this.app.open(t.id);
    this.talks.push(t);
    return t;
  }

  async done() {
    for (const t of this.talks.splice(0)) {
      const steps = t.events.flatMap((e) =>
        e.kind === "item_completed" && e.item.type === "tool_call"
          ? [e.item]
          : [],
      );
      this.steps.set(t.agent, [...this.stepsOf(t.agent), ...steps]);
      const thread = t.id;
      await this.app.call({ op: "update_thread", thread, hidden: true });
      await this.app.call({ op: "delete_thread", thread });
    }
  }

  stepsOf(agent: AgentKind): ToolCall[] {
    return this.steps.get(agent) ?? [];
  }

  async fork(t: Talk, turn: string): Promise<Talk> {
    const { id } = await this.app.call({
      op: "fork_thread",
      thread: t.id,
      turn,
    });
    const fork = this.opened(new Talk(this, t.agent, id));
    await until("the fork has its history", () => fork.ends.length);
    fork.known();
    return fork;
  }

  async close() {
    this.app.close();
    await this.computer.close();
    this.issuer.close();
    this.desk.close();
    await this.hub.stop("SIGTERM");
    this.models.close();
  }
}

export class Talk {
  readonly lab: Lab;
  readonly agent: AgentKind;
  readonly id: string;
  private readonly heard = new Set<string>();

  constructor(lab: Lab, agent: AgentKind, id: string) {
    this.lab = lab;
    this.agent = agent;
    this.id = id;
  }

  get events(): StoredEvent[] {
    return this.lab.app.eventsOf(this.id);
  }

  get ends(): Ended[] {
    return this.events.filter((e) => e.kind === "turn_completed");
  }

  get turns(): string[] {
    return this.events.flatMap((e) =>
      e.kind === "turn_started" ? [e.turn] : [],
    );
  }

  get work(): BackgroundWork[] {
    return runningWork(this.lab.app.state.live[this.id]) ?? [];
  }

  status() {
    return this.lab.app.state.threads[this.id]?.status;
  }

  progress(): Progress[] {
    const turns = this.lab.app.state.views[this.id]?.turns ?? [];
    return turns.flatMap((turn) =>
      turn.entries.flatMap((e) =>
        e.type === "item" && e.item.progress ? [{ ...e.item.progress }] : [],
      ),
    );
  }

  context() {
    return this.lab.app.state.live[this.id]?.context;
  }

  known() {
    for (const e of this.ends) this.heard.add(e.turn);
  }

  async over(): Promise<Ended> {
    const end = await until(`a turn of ${this.agent} ends`, () =>
      this.ends.find((e) => !this.heard.has(e.turn)),
    );
    await until("the thread is idle", () => {
      const s = this.status();
      return s === "idle" || s === "error";
    });
    this.known();
    if (end.outcome === "failed")
      throw new Error(`${this.agent}'s turn failed: ${end.error}`);
    return end;
  }

  async say(...lines: string[]): Promise<string> {
    await this.send(program(...lines));
    await this.over();
    return this.said();
  }

  async send(text: string) {
    await this.lab.app.send(this.id, text, false);
  }

  said(): string {
    const texts = this.events.flatMap((e) =>
      e.kind === "item_completed" && e.item.type === "agent_message"
        ? [e.item.text]
        : [],
    );
    return texts.at(-1) ?? "";
  }

  asks(): { id: string; request: AgentRequest }[] {
    const done = new Set(
      this.events.flatMap((e) => (e.kind === "request_resolved" ? [e.id] : [])),
    );
    return this.events.flatMap((e) =>
      e.kind === "request" && !done.has(e.id)
        ? [{ id: e.id, request: e.request }]
        : [],
    );
  }

  answer(request: string, response: RequestResponse) {
    return this.lab.app.call({
      op: "respond",
      thread: this.id,
      request,
      response,
    });
  }

  stopTask(tool: string) {
    return this.lab.app.call({ op: "stop_agent", thread: this.id, tool });
  }
}

export async function until<T>(
  what: string,
  look: () => T | undefined | false,
  now = () => "",
  seconds = 45,
): Promise<T> {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    const found = look();
    if (found) return found;
    if (Date.now() > end) throw new Error(`timed out: ${what}${now()}`);
    await sleep(50);
  }
}

function repo(at: string) {
  fs.mkdirSync(at, { recursive: true });
  const git = (...args: string[]) =>
    execFileSync(
      "git",
      [
        "-c",
        "user.name=bench",
        "-c",
        "user.email=bench@example.invalid",
        ...args,
      ],
      { cwd: at, stdio: "ignore" },
    );
  git("init", "-q", "-b", "main");
  git("commit", "-q", "--allow-empty", "-m", "Start");
}

const LOOK_AGAIN = 150;
let looked = 0;
let commands: string[] = [];

export function running(command: string): number {
  if (Date.now() - looked > LOOK_AGAIN) {
    commands = pids().map((pid) => commandOf(pid));
    looked = Date.now();
  }
  return commands.filter((c) => c === command).length;
}
