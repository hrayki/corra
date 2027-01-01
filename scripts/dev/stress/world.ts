import fs from "node:fs";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import { openDatabase } from "../database.ts";
import { App } from "./app.ts";
import { Cloud } from "./cloud.ts";
import { Computer } from "./computer.ts";
import { HubProcess } from "./hubprocess.ts";
import { Ledger } from "./ledger.ts";
import { Link, freePort } from "./link.ts";
import { describe, sleep, why, withEnv } from "./processes.ts";
import { Random } from "./random.ts";

const REPO = path.resolve(import.meta.dirname, "../../..");
export const MARK = "CORRA_STRESS";

const SETUP = `
if [ ! -d app/.git ]; then
  rm -rf app && mkdir -p app && cd app
  echo '# app' > README.md
  git init -q -b main
  git add -A
  git -c user.name=stress -c user.email=stress@example.invalid commit -q -m 'Initial files'
fi
`;

export type WorldOptions = {
  seed: string;
  state: string;
  bins: { hub: string; runner: string };
  apps: number;
  computer?: { runner: string; env: Record<string, string> };
};

export type Violation = { what: string; detail: string };

export class World {
  readonly random: Random;
  readonly state: string;
  readonly ledger = new Ledger();
  readonly apps: App[] = [];
  readonly projects: { id: string; name: string }[] = [];
  readonly violations: Violation[] = [];
  readonly later = new Map<ReturnType<typeof setTimeout>, () => void>();
  readonly disturbed: { what: string; at: number }[] = [];
  watch!: App;
  desk!: App;
  hub!: HubProcess;
  cloud!: Cloud;
  computer!: Computer;
  step = "0.0";
  actions = 0;
  troubles = 0;
  hubBusy = false;
  readonly computerEnv: Record<string, string>;
  private readonly opts: WorldOptions;
  private made = 0;
  private stepsLog: number;

  constructor(opts: WorldOptions) {
    this.opts = opts;
    this.state = opts.state;
    this.random = new Random(opts.seed);
    fs.mkdirSync(this.logs, { recursive: true });
    this.stepsLog = fs.openSync(path.join(this.logs, "steps.log"), "a");
    this.computerEnv = { ...this.runnerEnv(), ...opts.computer?.env };
  }

  get logs(): string {
    return path.join(this.state, "logs");
  }

  note = (what: string) => {
    const t = new Date().toISOString();
    fs.writeSync(this.stepsLog, `${t} [${this.step}] ${what}\n`);
  };

  fail(what: string, detail: string) {
    if (this.violations.some((v) => v.what === what && v.detail === detail))
      return;
    this.violations.push({ what, detail });
    this.note(`BROKEN ${what}: ${detail}`);
    if (this.violations.length > 1) return;
    fs.writeFileSync(
      path.join(this.logs, "processes.txt"),
      this.processes().map(describe).join("\n"),
    );
    try {
      const to = path.join(this.logs, "broken.db");
      this.db((db) => db.prepare("VACUUM INTO ?").run(to));
    } catch (e) {
      this.note(`the database couldn't be kept: ${why(e)}`);
    }
  }

  private env(): Record<string, string> {
    const node = path.dirname(process.execPath);
    return {
      PATH: `${node}:/usr/local/bin:/usr/bin:/bin`,
      LANG: "C.UTF-8",
      TERM: "xterm-256color",
      SHELL: "/bin/bash",
      USER: "root",
      RUST_BACKTRACE: "1",
      NO_COLOR: "1",
      [MARK]: this.state,
    };
  }

  private runnerEnv(): Record<string, string> {
    return {
      ...this.env(),
      RUST_LOG: "corra_runner=info",
      CORRA_CLAUDE_BIN: path.join(REPO, "scripts/dev/fake-claude.ts"),
      CORRA_PARK_MINUTES: "1",
      FAKE_STEP_MS: "150",
      FAKE_AGENT_MS: "4000",
    };
  }

  async start() {
    const port = await freePort();
    this.hub = new HubProcess({
      dir: path.join(this.state, "hub"),
      logs: this.logs,
      port,
      env: {
        ...this.env(),
        CORRA_SPEECH_MODELS: "http://127.0.0.1:9/no-models",
      },
      from: this.opts.bins,
      note: this.note,
    });
    await this.hub.start();
    this.cloud = await Cloud.open({
      dir: path.join(this.state, "boxes"),
      logs: this.logs,
      hubPort: port,
      env: this.runnerEnv(),
      random: this.random,
      note: this.note,
    });
    this.watch = await this.newApp("watch");
    await this.prepare();
    for (let i = 0; i < this.opts.apps; i++)
      this.apps.push(await this.newApp("web"));
    this.desk = await this.newApp("desk", this.computer);
    await until("Desktop to use the computer's runner", 30_000, () => {
      return this.desk.throughRunner;
    });
    this.apps.push(this.desk);
  }

  async newApp(kind: string, computer?: Computer): Promise<App> {
    const port = Number(new URL(this.hub.url).port);
    const link = computer?.link ?? (await Link.open(port));
    return App.open({
      name: `${kind}${this.made++}`,
      hub: this.hub.url,
      link,
      socket: computer?.socket,
    });
  }

  private async prepare() {
    const app = this.watch;
    await until("the first app", 30_000, () => app.ready);
    await app.call({
      op: "set_secret",
      name: "daytona.api_url",
      value: this.cloud.url,
    });
    await app.call({
      op: "set_secret",
      name: "daytona.api_key",
      value: "stand-in",
    });
    await app.call({ op: "set_settings", settings: { idle_minutes: 1 } });
    for (const name of ["alpha", "beta"]) {
      const p = await app.call({
        op: "create_project",
        name,
        repos: [],
        provider: "daytona",
        size: "2x4",
        rules: "",
        script: SETUP,
        env: [],
      });
      this.projects.push({ id: p.id, name });
    }
    this.computer = await Computer.open({
      name: "laptop",
      dir: path.join(this.state, "laptop"),
      logs: this.logs,
      hubPort: Number(new URL(this.hub.url).port),
      env: this.computerEnv,
      runner: () => this.opts.computer?.runner ?? this.hub.runnerBin(),
      note: this.note,
    });
    const { code } = await app.call({
      op: "create_pairing_code",
      name: "laptop",
    });
    await this.computer.pair(code);
    this.computer.start();
    const id = this.computer.machine;
    await until(
      "the computer",
      60_000,
      () => app.state.machines[id]?.status === "connected",
    );
    const own = Object.values(app.state.projects).find(
      (p) => p.computer === id,
    );
    if (!own) throw new Error("the computer got no project");
    this.projects.push({ id: own.id, name: "laptop" });
  }

  db<T>(read: (db: DatabaseSync) => T): T {
    const db = openDatabase(path.join(this.hub.data, "corra.db"), {
      readOnly: true,
      timeout: 10_000,
    });
    try {
      return read(db);
    } finally {
      db.close();
    }
  }

  after(ms: number, what: string, undo: () => void) {
    const run = () => {
      this.later.delete(timer);
      this.note(`over: ${what}`);
      undo();
    };
    const timer = setTimeout(run, ms);
    this.later.set(timer, run);
  }

  endTroubles() {
    for (const [timer, run] of [...this.later]) {
      clearTimeout(timer);
      run();
    }
    this.cloud.calm();
    for (const b of this.cloud.live()) b.link.heal();
    for (const a of [...this.apps, this.watch]) a.link.heal();
    this.computer.wake();
    this.computer.link.heal();
    this.computer.start();
  }

  processes = () => withEnv(MARK, this.state);

  async close() {
    for (const [timer] of this.later) clearTimeout(timer);
    this.later.clear();
    for (const a of [...this.apps, this.watch]) a?.close();
    await this.computer?.close();
    await this.hub?.stop("SIGTERM");
    await this.cloud?.close(this.violations.length > 0);
  }
}

export async function until(
  what: string,
  within: number,
  ready: () => boolean | Promise<boolean>,
) {
  const end = Date.now() + within;
  while (!(await ready())) {
    if (Date.now() > end) throw new Error(`gave up waiting for ${what}`);
    await sleep(50);
  }
}
