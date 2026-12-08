import net from "node:net";
import os from "node:os";
import path from "node:path";
import { EventEmitter } from "node:events";

export function defaultLocalSocketPath(): string {
  return (
    process.env.CORRA_LOCAL_SOCKET?.trim() ||
    path.join(os.homedir(), ".corra", "local.sock")
  );
}

export function socketReachable(
  socketPath: string,
  timeoutMs = 1000,
): Promise<boolean> {
  return new Promise((resolve) => {
    const sock = net.createConnection(socketPath);
    const done = (up: boolean) => {
      clearTimeout(timer);
      sock.removeAllListeners();
      sock.destroy();
      resolve(up);
    };
    const timer = setTimeout(() => done(false), timeoutMs);
    sock.once("connect", () => done(true));
    sock.once("error", () => done(false));
  });
}

type PendingCall = {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout;
};

export class LocalSocketClient extends EventEmitter {
  private readonly socketPath: string;
  private socket: net.Socket | null = null;
  private buffer = "";
  private nextId = 1;
  private pending = new Map<number, PendingCall>();
  private reconnectTimer: NodeJS.Timeout | null = null;
  private backoffMs = 500;
  private closed = false;
  private _connected = false;
  private _lastSnapshot: Record<string, unknown> | null = null;

  constructor(socketPath: string = defaultLocalSocketPath()) {
    super();
    this.socketPath = socketPath;
  }

  get path(): string {
    return this.socketPath;
  }

  get connected(): boolean {
    return this._connected;
  }

  get lastSnapshot(): Record<string, unknown> | null {
    return this._lastSnapshot;
  }

  start(): void {
    this.closed = false;
    this.connect();
  }

  snapshot(timeoutMs = 2000): Promise<Record<string, unknown> | null> {
    if (!this._connected) return Promise.resolve(null);
    return new Promise((resolve) => {
      const sock = net.createConnection(this.socketPath);
      let buf = "";
      const done = (snap: Record<string, unknown> | null) => {
        clearTimeout(timer);
        sock.removeAllListeners();
        sock.destroy();
        if (snap) this._lastSnapshot = snap;
        resolve(snap ?? this._lastSnapshot);
      };
      const timer = setTimeout(() => done(null), timeoutMs);
      sock.on("data", (chunk) => {
        buf += chunk.toString("utf8");
        let nl = buf.indexOf("\n");
        while (nl >= 0) {
          const line = buf.slice(0, nl).trim();
          buf = buf.slice(nl + 1);
          try {
            const parsed = JSON.parse(line) as Record<string, unknown>;
            if (parsed.t === "snapshot") return done(parsed);
          } catch {}
          nl = buf.indexOf("\n");
        }
      });
      sock.on("error", () => done(null));
      sock.on("close", () => done(null));
    });
  }

  retryNow(): void {
    if (this.closed || this._connected) return;
    this.backoffMs = 200;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.connect();
  }

  stop(): void {
    this.closed = true;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.failPending(new Error("local daemon client stopped"));
    if (this.socket) {
      this.socket.destroy();
      this.socket = null;
    }
    this._lastSnapshot = null;
    this.setConnected(false);
  }

  call<T = unknown>(
    body: Record<string, unknown>,
    timeoutMs = 15000,
  ): Promise<T> {
    if (!this.socket || !this._connected) {
      return Promise.reject(new Error("local runner daemon is not connected"));
    }
    const id = this.nextId++;
    const line = JSON.stringify({ ...body, id }) + "\n";
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(
          new Error(`local daemon timed out on ${String(body.op ?? "call")}`),
        );
      }, timeoutMs);
      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
      });
      this.socket!.write(line, (err) => {
        if (err) {
          clearTimeout(timer);
          this.pending.delete(id);
          reject(err);
        }
      });
    });
  }

  private setConnected(next: boolean): void {
    if (this._connected === next) return;
    this._connected = next;
    this.emit("connected", next);
  }

  private connect(): void {
    if (this.closed || this.socket) return;
    const sock = net.createConnection(this.socketPath);
    this.socket = sock;
    this.buffer = "";

    sock.on("connect", () => {
      this.backoffMs = 500;
      this.setConnected(true);
    });

    sock.on("data", (chunk) => {
      this.buffer += chunk.toString("utf8");
      let nl = this.buffer.indexOf("\n");
      while (nl >= 0) {
        const line = this.buffer.slice(0, nl).trim();
        this.buffer = this.buffer.slice(nl + 1);
        if (line) this.handleLine(line);
        nl = this.buffer.indexOf("\n");
      }
    });

    sock.on("error", () => {
      this.handleDisconnect();
    });

    sock.on("close", () => {
      this.handleDisconnect();
    });
  }

  private handleLine(line: string): void {
    let parsed: Record<string, unknown>;
    try {
      parsed = JSON.parse(line) as Record<string, unknown>;
    } catch {
      return;
    }
    if (parsed.t === "reply" && typeof parsed.id === "number") {
      const id =
        parsed.id === 0 && parsed.err && this.pending.size === 1
          ? [...this.pending.keys()][0]
          : parsed.id;
      const p = this.pending.get(id);
      if (!p) return;
      clearTimeout(p.timer);
      this.pending.delete(id);
      if (typeof parsed.err === "string" && parsed.err) {
        p.reject(new Error(parsed.err));
      } else {
        p.resolve(parsed.ok);
      }
      return;
    }
    if (typeof parsed.t === "string") {
      if (parsed.t === "snapshot") {
        this._lastSnapshot = parsed;
      }
      this.emit("message", parsed);
    }
  }

  private handleDisconnect(): void {
    if (this.socket) {
      this.socket.removeAllListeners();
      this.socket.destroy();
      this.socket = null;
    }
    this._lastSnapshot = null;
    this.setConnected(false);
    this.failPending(new Error("local daemon disconnected"));
    if (this.closed || this.reconnectTimer) return;
    const wait = this.backoffMs;
    this.backoffMs = Math.min(this.backoffMs * 2, 5000);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, wait);
  }

  private failPending(err: Error): void {
    for (const [id, p] of this.pending) {
      clearTimeout(p.timer);
      p.reject(err);
      this.pending.delete(id);
    }
  }
}
