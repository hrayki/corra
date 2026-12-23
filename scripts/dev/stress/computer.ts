import fs from "node:fs";
import path from "node:path";
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { promisify } from "node:util";
import { Link } from "./link.ts";
import {
  freezeAll,
  killAll,
  signal,
  sleep,
  thawAll,
  withEnv,
} from "./processes.ts";

export const DESK = "CORRA_STRESS_COMPUTER";

export type ComputerOptions = {
  name: string;
  dir: string;
  logs: string;
  hubPort: number;
  env: Record<string, string>;
  runner: () => string;
  note: (what: string) => void;
};

export class Computer {
  readonly home: string;
  readonly link: Link;
  readonly name: string;
  on = false;
  asleep = false;
  starts = 0;
  machine = "";
  private readonly opts: ComputerOptions;
  private child?: ChildProcess;
  private leaving?: Promise<void>;

  private constructor(opts: ComputerOptions, link: Link) {
    this.opts = opts;
    this.name = opts.name;
    this.link = link;
    this.home = path.join(opts.dir, "home");
    fs.mkdirSync(path.join(this.home, "tmp"), { recursive: true });
    fs.mkdirSync(path.join(this.home, ".local/bin"), { recursive: true });
  }

  static async open(opts: ComputerOptions): Promise<Computer> {
    return new Computer(opts, await Link.open(opts.hubPort));
  }

  get socket(): string {
    return path.join(this.home, ".corra/local.sock");
  }

  private get bin(): string {
    return path.join(this.home, ".local/bin/corra-runner");
  }

  private get token(): string {
    return path.join(this.home, "token");
  }

  private get env(): Record<string, string> {
    return {
      ...this.opts.env,
      HOME: this.home,
      TMPDIR: path.join(this.home, "tmp"),
      [DESK]: this.home,
    };
  }

  processes = () => withEnv(DESK, this.home);

  async pair(code: string) {
    fs.copyFileSync(this.opts.runner(), this.bin);
    const { stdout } = await promisify(execFile)(
      this.bin,
      [
        "pair",
        "--hub",
        this.link.url,
        "--code",
        code,
        "--name",
        this.name,
        "--token-file",
        this.token,
        "--json",
      ],
      { env: this.env, cwd: this.home },
    );
    this.machine = JSON.parse(stdout).machine_id;
  }

  start() {
    if (this.on) return;
    this.on = true;
    if (this.leaving) void this.leaving.then(() => this.launch());
    else this.launch();
  }

  private launch() {
    if (!this.on || this.child) return;
    this.starts++;
    const log = fs.openSync(path.join(this.opts.logs, `${this.name}.log`), "a");
    const child = spawn(
      this.bin,
      [
        "--hub",
        this.link.url,
        "--token-file",
        this.token,
        "--local-socket",
        this.socket,
      ],
      {
        env: this.env,
        cwd: this.home,
        detached: true,
        stdio: ["ignore", log, log],
      },
    );
    this.child = child;
    fs.closeSync(log);
    child.on("exit", (code, sig) => {
      this.child = undefined;
      if (!this.on) return;
      this.opts.note(`${this.name}: its runner ended, ${sig ?? code}`);
      setTimeout(() => this.launch(), 1000);
    });
    child.unref();
  }

  runners(): number[] {
    return this.processes().filter((pid) => {
      try {
        const [first] = fs
          .readFileSync(`/proc/${pid}/cmdline`, "utf8")
          .split("\0");
        return first === this.bin;
      } catch {
        return false;
      }
    });
  }

  crash() {
    for (const pid of this.runners()) signal(pid, "SIGKILL");
  }

  async off(politely: boolean) {
    if (!this.on) return;
    this.wake();
    this.on = false;
    this.leaving = this.leave(politely);
    await this.leaving;
    this.leaving = undefined;
  }

  private async leave(politely: boolean) {
    if (politely) {
      for (const pid of this.runners()) signal(pid, "SIGTERM");
      const until = Date.now() + 5000;
      while (this.runners().length && Date.now() < until) await sleep(50);
    }
    await killAll(this.processes);
    this.link.cut();
  }

  suspend() {
    if (!this.on || this.asleep) return;
    this.asleep = true;
    freezeAll(this.processes);
    this.link.stall("up", "down");
  }

  wake() {
    if (!this.asleep) return;
    this.asleep = false;
    this.link.heal();
    thawAll(this.processes);
  }

  async close() {
    this.on = false;
    await killAll(this.processes);
    this.link.close();
  }
}
