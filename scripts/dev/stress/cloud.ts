import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Link } from "./link.ts";
import {
  freezeAll,
  isFrozen,
  killAll,
  signal,
  sleep,
  thawAll,
  withEnv,
} from "./processes.ts";
import type { Random } from "./random.ts";

export const BOX = "CORRA_STRESS_BOX";

export type BoxStatus =
  "booting" | "running" | "stopping" | "stopped" | "lost" | "deleted";

export type Mood = {
  late: number;
  fails: number;
  liesAfter: number;
  hangs: number;
  full: boolean;
};

const CALM: Mood = { late: 0, fails: 0, liesAfter: 0, hangs: 0, full: false };

export class Box {
  status: BoxStatus = "booting";
  dead = false;
  readonly id: string;
  readonly home: string;
  readonly link: Link;
  readonly keepsMemory: boolean;
  readonly labels: Record<string, string>;
  readonly name: string;
  readonly made = Date.now();
  changed = Date.now();

  constructor(
    id: string,
    name: string,
    home: string,
    link: Link,
    keepsMemory: boolean,
    labels: Record<string, string>,
  ) {
    this.id = id;
    this.name = name;
    this.home = home;
    this.link = link;
    this.keepsMemory = keepsMemory;
    this.labels = labels;
  }

  processes = () => withEnv(BOX, this.id);

  get machine(): string {
    return this.labels["corra-machine"] ?? "";
  }
}

type Request = { method: string; path: string; query: URLSearchParams };

class Refused extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export type CloudOptions = {
  dir: string;
  logs: string;
  hubPort: number;
  env: Record<string, string>;
  random: Random;
  note: (what: string) => void;
};

export class Cloud {
  mood: Mood = { ...CALM };
  readonly boxes = new Map<string, Box>();
  requests = 0;
  private readonly opts: CloudOptions;
  private server: http.Server;
  private waiting = new Set<() => void>();
  private images = new Map<string, string>();
  private failing: Random;

  private constructor(opts: CloudOptions) {
    this.opts = opts;
    this.failing = opts.random.fork("cloud");
    this.server = http.createServer((req, res) => void this.answer(req, res));
  }

  static async open(opts: CloudOptions): Promise<Cloud> {
    const c = new Cloud(opts);
    fs.mkdirSync(opts.dir, { recursive: true });
    await new Promise<void>((ok) => c.server.listen(0, "127.0.0.1", ok));
    return c;
  }

  get url(): string {
    const { port } = this.server.address() as AddressInfo;
    return `http://127.0.0.1:${port}`;
  }

  calm() {
    this.mood = { ...CALM };
  }

  live(): Box[] {
    return [...this.boxes.values()].filter(
      (b) => b.status !== "deleted" && b.status !== "lost",
    );
  }

  of(machine: string): Box | undefined {
    return this.live().find((b) => b.machine === machine);
  }

  private set(box: Box, status: BoxStatus) {
    if (box.status === status) return;
    this.opts.note(`${box.name} ${box.status} -> ${status}`);
    box.status = status;
    box.changed = Date.now();
    for (const f of [...this.waiting]) f();
  }

  private changes(within: number): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.waiting.delete(done);
        resolve();
      };
      const timer = setTimeout(done, within);
      this.waiting.add(done);
    });
  }

  private async answer(req: http.IncomingMessage, res: http.ServerResponse) {
    this.requests++;
    const url = new URL(req.url ?? "/", this.url);
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c as Buffer);
    const body = chunks.length
      ? JSON.parse(Buffer.concat(chunks).toString() || "null")
      : null;
    const at: Request = {
      method: req.method ?? "GET",
      path: url.pathname,
      query: url.searchParams,
    };
    const r = this.failing;
    const { late, fails, liesAfter, hangs } = this.mood;
    const [wait, fail, lie, hang, code] = [
      r.next() * late,
      r.chance(fails),
      r.chance(liesAfter),
      r.chance(hangs),
      r.pick([500, 502, 503, 429]) ?? 500,
    ];
    const say = (status: number, v: unknown) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(v));
    };
    if (wait) await sleep(wait);
    if (hang) {
      this.opts.note(`api: ${at.method} ${at.path} gets no answer`);
      await sleep(5000 + r.next() * 15000);
      res.destroy();
      return;
    }
    if (fail) {
      this.opts.note(`api: ${at.method} ${at.path} fails with ${code}`);
      return say(code, { message: "the stand-in is having a bad time" });
    }
    try {
      const v = await this.route(at, body);
      if (lie) {
        this.opts.note(`api: ${at.method} ${at.path} worked but says ${code}`);
        return say(code, { message: "the stand-in did it and failed anyway" });
      }
      say(200, v);
    } catch (e) {
      if (e instanceof Refused) return say(e.status, { message: e.message });
      this.opts.note(`api: ${at.method} ${at.path} broke: ${e}`);
      say(500, { message: String(e) });
    }
  }

  private async route(at: Request, body: any): Promise<unknown> {
    const parts = at.path.split("/").filter(Boolean);
    const on = (method: string, ...want: string[]) =>
      at.method === method &&
      parts.length === want.length &&
      want.every((w, i) => w === "*" || w === parts[i]);
    if (on("POST", "images")) {
      this.images.set(body.name, "ready");
      return { id: body.name, status: "ready" };
    }
    if (on("GET", "images", "*"))
      return { id: parts[1], status: this.images.get(parts[1]) ?? "failed" };
    if (on("POST", "sandboxes")) return this.create(body);
    if (on("GET", "sandboxes", "search") || on("GET", "sandboxes"))
      return { sandboxes: this.live().map((b) => this.shown(b)) };
    const box = this.boxes.get(parts[1]);
    if (!box || box.status === "deleted" || box.status === "lost")
      throw new Refused(404, "no such sandbox");
    if (on("GET", "sandboxes", "*")) return this.wait(box, at.query);
    if (on("POST", "sandboxes", "*", "stop")) return this.stop(box);
    if (on("POST", "sandboxes", "*", "start")) return this.start(box);
    if (on("DELETE", "sandboxes", "*")) return this.remove(box);
    if (on("POST", "toolbox", "*", "processes")) return this.run(box, body);
    throw new Refused(404, `nothing at ${at.method} ${at.path}`);
  }

  private shown(b: Box) {
    return {
      id: b.id,
      status: b.status,
      labels: b.labels,
      toolbox_proxy_url: `${this.url}/toolbox`,
    };
  }

  private async wait(box: Box, query: URLSearchParams) {
    const want = query.get("wait");
    const until = Date.now() + Number(query.get("timeout_ms") ?? 0);
    while (want && box.status !== want && Date.now() < until) {
      if (["deleted", "lost"].includes(box.status))
        throw new Refused(404, "no such sandbox");
      await this.changes(until - Date.now());
    }
    return this.shown(box);
  }

  private room() {
    if (this.mood.full)
      throw new Refused(507, "no capacity left for another sandbox");
  }

  private async create(body: any) {
    this.room();
    const id = randomUUID();
    const home = path.join(this.opts.dir, id, "home");
    fs.mkdirSync(path.join(home, "tmp"), { recursive: true });
    const link = await Link.open(this.opts.hubPort);
    const box = new Box(
      id,
      body.name,
      home,
      link,
      this.failing.chance(0.5),
      body.labels,
    );
    this.boxes.set(id, box);
    this.opts.note(
      `${box.name} made${box.keepsMemory ? ", keeps its memory" : ""}`,
    );
    setTimeout(
      () => {
        if (box.status === "booting") this.set(box, "running");
      },
      50 + this.failing.next() * 800,
    );
    return this.shown(box);
  }

  private async stop(box: Box) {
    if (box.status === "stopped") return this.shown(box);
    this.set(box, "stopping");
    void this.halt(box);
    return this.shown(box);
  }

  private async halt(box: Box) {
    await sleep(this.failing.next() * 400);
    if (box.status !== "stopping") return;
    if (box.keepsMemory && !box.dead) {
      freezeAll(box.processes);
      box.link.cut();
    } else {
      await killAll(box.processes);
      box.link.cut();
    }
    this.set(box, "stopped");
  }

  private async start(box: Box) {
    if (box.status === "running") return this.shown(box);
    if (box.status === "stopping") throw new Refused(409, "it is stopping");
    this.room();
    this.set(box, "booting");
    box.link.heal();
    setTimeout(
      () => {
        if (box.status !== "booting") return;
        thawAll(box.processes);
        this.set(box, "running");
      },
      50 + this.failing.next() * 800,
    );
    return this.shown(box);
  }

  private async remove(box: Box) {
    this.set(box, "deleted");
    await this.end(box);
    this.erase(box);
    return {};
  }

  private async end(box: Box) {
    box.link.close();
    await killAll(box.processes);
  }

  private erase(box: Box) {
    fs.rmSync(path.dirname(box.home), { recursive: true, force: true });
  }

  private run(box: Box, body: any) {
    if (box.status !== "running") throw new Refused(409, "it isn't running");
    const log = fs.openSync(path.join(this.opts.logs, `${box.name}.log`), "a");
    const [command, ...args] = body.argv as string[];
    const child = spawn(command, args, {
      cwd: box.home,
      detached: true,
      stdio: ["ignore", log, log],
      env: {
        ...this.opts.env,
        HOME: box.home,
        TMPDIR: path.join(box.home, "tmp"),
        [BOX]: box.id,
        ...body.env,
        CORRA_HUB: box.link.url,
      },
    });
    fs.closeSync(log);
    box.dead = false;
    child.on("exit", (code, sig) => {
      if (box.status === "running" && !box.processes().length) box.dead = true;
      this.opts.note(`${box.name}: its start command ended, ${sig ?? code}`);
    });
    child.unref();
    return { pid: child.pid };
  }

  runners(box: Box): number[] {
    const bin = path.join(box.home, ".local/bin/corra-runner");
    return box.processes().filter((pid) => {
      try {
        const [first] = fs
          .readFileSync(`/proc/${pid}/cmdline`, "utf8")
          .split("\0");
        return first === bin;
      } catch {
        return false;
      }
    });
  }

  crashRunner(box: Box) {
    for (const pid of this.runners(box)) signal(pid, "SIGKILL");
  }

  async reboot(box: Box) {
    if (box.status !== "running") return;
    await killAll(box.processes);
    box.link.cut();
    box.dead = true;
    this.set(box, "stopped");
  }

  async lose(box: Box) {
    this.set(box, "lost");
    await this.end(box);
    this.erase(box);
  }

  frozen(box: Box): boolean {
    const all = box.processes();
    return all.length > 0 && all.every(isFrozen);
  }

  async close(keep: boolean) {
    for (const b of this.live()) {
      b.status = "deleted";
      await this.end(b);
      if (!keep) this.erase(b);
    }
    this.server.closeAllConnections();
    this.server.close();
  }
}
