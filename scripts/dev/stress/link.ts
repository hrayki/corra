import net from "node:net";

type Way = "up" | "down";

const HELD = 256 * 1024;
const LIVE = /^GET \S+ HTTP\/1\.1\r\n[^]*\r\nupgrade: websocket\r\n/i;

class Side {
  queued: Buffer[] = [];
  bytes = 0;
  ended = false;
  timer: ReturnType<typeof setTimeout> | null = null;
  readonly from: net.Socket;
  readonly to: net.Socket;
  readonly way: Way;

  constructor(from: net.Socket, to: net.Socket, way: Way) {
    this.from = from;
    this.to = to;
    this.way = way;
  }
}

class Pair {
  deaf = false;
  live = false;
  readonly near: net.Socket;
  readonly far: net.Socket;
  readonly sides: Side[];
  private readonly link: Link;

  constructor(link: Link, near: net.Socket, far: net.Socket) {
    this.link = link;
    this.near = near;
    this.far = far;
    this.sides = [new Side(near, far, "up"), new Side(far, near, "down")];
    for (const side of this.sides) {
      side.from.on("data", (chunk) => {
        if (this.deaf) return;
        if (side.way === "up" && LIVE.test(chunk.toString("latin1")))
          this.live = true;
        side.queued.push(chunk as Buffer);
        side.bytes += chunk.length;
        if (side.bytes > HELD) side.from.pause();
        this.pump(side);
      });
      side.from.on("error", () => {});
      side.from.on("close", () => {
        side.ended = true;
        this.pump(side);
      });
    }
  }

  pump(side: Side) {
    if (side.timer || this.deaf || this.link.stalled.has(side.way)) return;
    const next = side.queued[0];
    if (!next) {
      if (side.ended) this.close();
      return;
    }
    const { delay, rate } = this.link;
    const wait = delay + (rate ? (next.length / rate) * 1000 : 0);
    const go = () => {
      side.timer = null;
      if (this.deaf || this.link.stalled.has(side.way)) return;
      side.queued.shift();
      side.bytes -= next.length;
      if (!side.to.destroyed) side.to.write(next);
      if (side.bytes <= HELD) side.from.resume();
      this.pump(side);
    };
    if (wait > 0) side.timer = setTimeout(go, wait);
    else go();
  }

  close() {
    for (const side of this.sides) if (side.timer) clearTimeout(side.timer);
    this.near.destroy();
    this.far.destroy();
    this.link.pairs.delete(this);
  }

  half(which: "near" | "far") {
    this.deaf = true;
    this[which].destroy();
    const other = which === "near" ? this.far : this.near;
    if (other.destroyed) return this.close();
    other.once("close", () => this.link.pairs.delete(this));
    other.resume();
  }
}

export class Link {
  readonly pairs = new Set<Pair>();
  readonly stalled = new Set<Way>();
  delay = 0;
  rate = 0;
  refuses = false;
  private server: net.Server;
  private readonly target: number;

  private constructor(server: net.Server, target: number) {
    this.server = server;
    this.target = target;
    server.on("connection", (near) => this.take(near));
  }

  static async open(target: number): Promise<Link> {
    const server = net.createServer();
    await new Promise<void>((ok, no) => {
      server.once("error", no);
      server.listen(0, "127.0.0.1", ok);
    });
    return new Link(server, target);
  }

  get port(): number {
    return (this.server.address() as net.AddressInfo).port;
  }

  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  get halfCut(): boolean {
    return [...this.pairs].some((p) => p.deaf && p.live);
  }

  private take(near: net.Socket) {
    near.on("error", () => {});
    if (this.refuses) {
      near.destroy();
      return;
    }
    const far = net.connect(this.target, "127.0.0.1");
    this.pairs.add(new Pair(this, near, far));
  }

  cut() {
    for (const p of [...this.pairs]) p.close();
  }

  cutHalf(which: "near" | "far") {
    for (const p of [...this.pairs]) p.half(which);
  }

  stall(...ways: Way[]) {
    for (const w of ways) this.stalled.add(w);
  }

  slow(delay: number, rate: number) {
    this.delay = delay;
    this.rate = rate;
  }

  heal() {
    this.stalled.clear();
    this.refuses = false;
    this.slow(0, 0);
    for (const p of [...this.pairs]) for (const s of p.sides) p.pump(s);
  }

  close() {
    this.cut();
    this.server.close();
  }
}

export async function freePort(): Promise<number> {
  const s = net.createServer();
  await new Promise<void>((ok) => s.listen(0, "127.0.0.1", ok));
  const { port } = s.address() as net.AddressInfo;
  await new Promise((ok) => s.close(ok));
  return port;
}
