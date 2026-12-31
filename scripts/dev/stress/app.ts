import fs from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
import type { AppCall } from "../../../web/src/proto/AppCall.ts";
import type { AppReplies } from "../../../web/src/proto/AppReplies.ts";
import type { HubToApp } from "../../../web/src/proto/HubToApp.ts";
import type { InputPart } from "../../../web/src/proto/InputPart.ts";
import type { Interrupted } from "../../../web/src/proto/Interrupted.ts";
import type { LocalState } from "../../../web/src/proto/LocalState.ts";
import type { StoredEvent } from "../../../web/src/proto/StoredEvent.ts";
import type { Thread } from "../../../web/src/proto/Thread.ts";
import type { State } from "../../../web/src/lib/model.ts";
import type { CorraDesktopApi } from "../../../desktop/src/shared/bridge.ts";
import { WindowPipes } from "../../../desktop/src/main/localPipe.ts";
import { LocalSocketClient } from "../../../desktop/src/main/localSocket.ts";
import { desks } from "./desktop.ts";
import type { Link } from "./link.ts";

const LIB = new URL("../../../web/src/lib/", import.meta.url).href;
const DESKTOP = new URL("./desktop.ts", import.meta.url).href;

type Lib = {
  boot: () => Promise<void>;
  state: State;
  call: <C extends AppCall>(c: C) => Promise<AppReplies[C["op"]]>;
  feed: {
    openThread(id: string): void;
    closeThread(id: string): void;
    eventsOf(id: string): StoredEvent[];
    addPending(
      thread: string,
      parts: InputPart[],
      queued: boolean,
      client: string,
    ): number;
    settlePending(thread: string, id: number, queued: boolean): void;
    dropPending(thread: string, id: number): void;
    stopThread(thread: string): Promise<void>;
    takeRestored(thread: string): unknown;
  };
  useConn: (c: null) => void;
  withdraw: (message: string, edit: boolean) => boolean;
  waitsForHub: (message: string) => boolean;
};

function prepare() {
  const g = globalThis as Record<string, unknown>;
  if (g.corraDesks) return;
  g.corraDesks = desks;
  g.window = new EventTarget();
  g.document = Object.assign(new EventTarget(), {
    visibilityState: "visible",
    querySelectorAll: () => [],
  });
  registerHooks({
    resolve(spec, context, next) {
      const parent = context.parentURL ? new URL(context.parentURL) : null;
      const app = parent?.searchParams.get("app");
      if (!app || !spec.startsWith(".")) return next(spec, context);
      const u = new URL(spec, parent!);
      if (!fs.existsSync(fileURLToPath(u))) u.pathname += ".ts";
      const at = /\/lib\/bridge\.ts$/.test(u.pathname) ? new URL(DESKTOP) : u;
      at.searchParams.set("app", app);
      return {
        url: at.href,
        shortCircuit: true,
        format: "module-typescript",
      };
    },
  });
}

export type AppOptions = {
  name: string;
  hub: string;
  link: Link;
  socket?: string;
};

let origin = "";
const plainFetch = globalThis.fetch;
let asked = "";
globalThis.fetch = (input, init) =>
  plainFetch(
    typeof input === "string" && input.startsWith("/") ? asked + input : input,
    init,
  );

export class App {
  readonly name: string;
  readonly link: Link;
  readonly opened = new Set<string>();
  readonly desktop: boolean;
  closed = false;
  private lib!: Lib;
  private local: LocalSocketClient | null = null;
  private pipes: WindowPipes | null = null;

  private constructor(opts: AppOptions) {
    this.name = opts.name;
    this.link = opts.link;
    this.desktop = !!opts.socket;
  }

  static async open(opts: AppOptions): Promise<App> {
    prepare();
    asked = opts.hub;
    const app = new App(opts);
    if (opts.socket) app.wire(opts.socket);
    app.place();
    const part = (name: string) =>
      import(`${LIB}${name}.ts?app=${encodeURIComponent(opts.name)}`);
    const [connect, state, transport, feed] = [
      await part("connect"),
      await part("state"),
      await part("transport"),
      await part("feed"),
    ];
    app.lib = {
      boot: connect.boot,
      state: state.state,
      call: transport.call,
      useConn: transport.useConn,
      withdraw: transport.withdraw,
      waitsForHub: transport.waitsForHub,
      feed,
    };
    await app.boot();
    return app;
  }

  private place() {
    origin = this.link.url;
    (globalThis as Record<string, unknown>).location = {
      origin,
      href: `${origin}/`,
      protocol: "http:",
    };
  }

  private wire(socket: string) {
    const lines = new Set<(e: { pipe: number; line: string }) => void>();
    const ups = new Set<(e: { pipe: number; up: boolean }) => void>();
    const changes = new Set<(l: LocalState | null) => void>();
    const local = new LocalSocketClient(socket);
    this.local = local;
    this.pipes = new WindowPipes(
      async () => socket,
      (_window, e) => {
        if (e.kind === "line")
          for (const f of [...lines]) f({ pipe: e.pipe, line: e.line });
        else for (const f of [...ups]) f({ pipe: e.pipe, up: e.up });
      },
    );
    local.on("connected", (up: boolean) => {
      if (!up) for (const f of [...changes]) f(null);
    });
    local.on("message", (m: HubToApp) => {
      if (m.t === "snapshot" && m.local)
        for (const f of [...changes]) f(m.local);
    });
    local.start();
    const listen =
      <T>(all: Set<(e: T) => void>) =>
      (f: (e: T) => void) => {
        all.add(f);
        return () => void all.delete(f);
      };
    const pipes = this.pipes;
    const api: Partial<CorraDesktopApi> = {
      hubs: {
        active: async () => ({
          id: "stress",
          name: "stress",
          url: this.link.url,
        }),
      } as CorraDesktopApi["hubs"],
      local: {
        state: async () => {
          const s = await local.snapshot();
          return s?.t === "snapshot" ? (s.local ?? null) : null;
        },
        open: (pipe) => pipes.open(1, pipe),
        send: async (pipe, line) => pipes.send(1, pipe, line),
        close: async (pipe) => pipes.close(1, pipe),
        onLine: listen(lines),
        onConnected: listen(ups),
        onChanged: listen(changes),
      },
    };
    desks.set(this.name, api);
  }

  async boot() {
    this.place();
    await this.lib.boot();
  }

  get state(): State {
    return this.lib.state;
  }

  get gaveUp(): boolean {
    return ["unreachable", "signin"].includes(this.state.hub);
  }

  get ready(): boolean {
    return this.state.conn === "open" && this.state.hubSynced;
  }

  get throughRunner(): boolean {
    return this.state.connection === "runner-linked";
  }

  get atHub(): boolean {
    return (
      this.ready &&
      this.state.connection !== "runner-local" &&
      (!this.throughRunner || this.state.local.hubConnected)
    );
  }

  threads(): Thread[] {
    return Object.values(this.state.threads).sort((a, b) =>
      a.id < b.id ? -1 : 1,
    );
  }

  call<C extends AppCall>(c: C): Promise<AppReplies[C["op"]]> {
    return this.lib.call(c);
  }

  eventsOf(thread: string): StoredEvent[] {
    return this.lib.feed.eventsOf(thread);
  }

  open(thread: string) {
    this.opened.add(thread);
    this.lib.feed.openThread(thread);
  }

  leave(thread: string) {
    this.opened.delete(thread);
    this.lib.feed.closeThread(thread);
  }

  async send(
    thread: string,
    text: string,
    queue: boolean,
    client: string = randomUUID(),
    files: InputPart[] = [],
  ): Promise<{ queued: boolean }> {
    const input: InputPart[] = [{ type: "text", text }, ...files];
    const { feed } = this.lib;
    const pending = feed.addPending(thread, input, queue, client);
    try {
      const r = await this.call({
        op: "send",
        thread,
        input,
        queue,
        client_id: client,
      });
      feed.settlePending(thread, pending, r.queued);
      return r;
    } catch (e) {
      feed.dropPending(thread, pending);
      throw e;
    }
  }

  async upload(
    thread: string,
    name: string,
    body: Uint8Array<ArrayBuffer>,
    media_type?: string,
  ): Promise<InputPart> {
    const r = await fetch(
      `${this.link.url}/upload/${thread}?name=${encodeURIComponent(name)}`,
      { method: "POST", body, signal: AbortSignal.timeout(120_000) },
    );
    const said = await r.json();
    if (!r.ok) throw new Error(`upload: ${said.error ?? r.status}`);
    return { type: "file", ...said, media_type };
  }

  async stop(thread: string): Promise<Interrupted> {
    const { feed } = this.lib;
    await feed.stopThread(thread);
    return { unsent: [] };
  }

  holds(thread: string, message: string): "app" | "runner" | undefined {
    if (this.lib.waitsForHub(message)) return "app";
    const queue = this.state.queues[thread];
    return this.desktop && queue?.some((q) => q.id === message)
      ? "runner"
      : undefined;
  }

  async takeBack(thread: string, message: string, edit: boolean) {
    if (this.holds(thread, message) !== "runner")
      return this.lib.withdraw(message, edit);
    await this.call({ op: "unqueue", thread, item: message, send: false });
    return true;
  }

  given(): { thread: string; text: string }[] {
    return Object.entries(this.state.restore).map(([thread, back]) => ({
      thread,
      text: (back?.parts ?? [])
        .flat()
        .map((p) => (p.type === "text" ? p.text : ""))
        .join("\n"),
    }));
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.lib.useConn(null);
    this.local?.stop();
    this.pipes?.closeAll();
    this.link.close();
  }
}

export const uuid7 = (): string => {
  const hex = randomUUID().replace(/-/g, "");
  const ms = Date.now().toString(16).padStart(12, "0");
  const s = `${ms}7${hex.slice(13)}`;
  return `${s.slice(0, 8)}-${s.slice(8, 12)}-${s.slice(12, 16)}-${s.slice(16, 20)}-${s.slice(20)}`;
};
