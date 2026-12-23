import fs from "node:fs";
import path from "node:path";
import { spawn, type ChildProcess } from "node:child_process";
import { sleep } from "./processes.ts";

export type HubOptions = {
  dir: string;
  logs: string;
  port: number;
  env: Record<string, string>;
  from: { hub: string; runner: string };
  note: (what: string) => void;
};

export class HubProcess {
  child: ChildProcess | null = null;
  build = 0;
  starts = 0;
  upSince = 0;
  readonly url: string;
  private readonly opts: HubOptions;
  private stopping = false;

  constructor(opts: HubOptions) {
    this.opts = opts;
    this.url = `http://127.0.0.1:${opts.port}`;
    for (const d of ["data", "home", "tmp"])
      fs.mkdirSync(path.join(opts.dir, d), { recursive: true });
    this.lay();
  }

  get data(): string {
    return path.join(this.opts.dir, "data");
  }

  get tmp(): string {
    return path.join(this.opts.dir, "tmp");
  }

  get log(): string {
    return path.join(this.opts.logs, "hub.log");
  }

  get pid(): number | undefined {
    return this.child?.pid;
  }

  get up(): boolean {
    return !!this.child && !this.stopping;
  }

  private bin(name: string, build = this.build): string {
    return path.join(this.opts.dir, "builds", String(build), name);
  }

  private lay() {
    fs.mkdirSync(path.dirname(this.bin("x")), { recursive: true });
    fs.copyFileSync(this.opts.from.hub, this.bin("corra-hub"));
    fs.copyFileSync(this.opts.from.runner, this.bin("corra-runner"));
    if (this.build)
      fs.appendFileSync(this.bin("corra-runner"), `build ${this.build}\n`);
  }

  runnerBin(): string {
    return this.bin("corra-runner");
  }

  newer() {
    const old = this.build;
    this.build++;
    this.lay();
    if (old > 0)
      fs.rmSync(path.dirname(this.bin("x", old - 1)), {
        recursive: true,
        force: true,
      });
    this.opts.note(`the hub's build is now ${this.build}`);
  }

  async start(): Promise<void> {
    if (this.child) throw new Error("the hub is already up");
    const log = fs.openSync(this.log, "a");
    this.starts++;
    this.stopping = false;
    const child = spawn(
      this.bin("corra-hub"),
      [
        "--data",
        this.data,
        "serve",
        "--listen",
        `127.0.0.1:${this.opts.port}`,
        "--dev-no-auth",
      ],
      {
        cwd: this.opts.dir,
        stdio: ["ignore", log, log],
        env: {
          ...this.opts.env,
          HOME: path.join(this.opts.dir, "home"),
          TMPDIR: this.tmp,
          RUST_LOG: "corra_hub=info",
          CORRA_RUNNER_BIN: this.runnerBin(),
          CORRA_RELEASES: "http://127.0.0.1:9/no-releases",
          CORRA_THEMES: "http://127.0.0.1:9/no-themes",
        },
      },
    );
    fs.closeSync(log);
    this.child = child;
    child.on("exit", (code, sig) => {
      if (this.child !== child) return;
      this.child = null;
      if (!this.stopping)
        this.opts.note(`the hub ended by itself, ${sig ?? code}`);
    });
    const until = Date.now() + 60_000;
    while (this.child === child) {
      const r = await fetch(`${this.url}/auth/state`).catch(() => null);
      if (r?.ok) {
        this.upSince = Date.now();
        return;
      }
      if (Date.now() > until) throw new Error("the hub didn't start in 60 s");
      await sleep(50);
    }
    throw new Error("the hub ended while it started");
  }

  async stop(sig: "SIGTERM" | "SIGKILL"): Promise<number> {
    const child = this.child;
    if (!child) return 0;
    this.stopping = true;
    const began = Date.now();
    const ended = new Promise<void>((ok) => child.once("exit", () => ok()));
    child.kill(sig);
    await ended;
    this.child = null;
    return Date.now() - began;
  }
}
