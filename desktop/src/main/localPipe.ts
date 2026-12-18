import net from "node:net";

export type PipeEvent =
  | { kind: "line"; pipe: number; line: string }
  | { kind: "connected"; pipe: number; up: boolean };

type Emit = (windowId: number, event: PipeEvent) => void;
type SocketPath = () => Promise<string | null>;

class Pipe {
  readonly id: number;
  private socket: net.Socket | null = null;
  private buffer = "";
  private connected = false;
  private closed = false;
  private readonly windowId: number;
  private readonly emit: Emit;

  constructor(windowId: number, id: number, emit: Emit) {
    this.windowId = windowId;
    this.id = id;
    this.emit = emit;
  }

  async open(socketPath: SocketPath): Promise<void> {
    let path: string | null = null;
    try {
      path = await socketPath();
    } catch (e) {
      console.warn("couldn't find the runner socket", e);
    }
    if (this.closed) return;
    if (!path) {
      this.emitConnected(false);
      return;
    }
    const sock = net.createConnection(path);
    sock.setEncoding("utf8");
    this.socket = sock;
    sock.on("connect", () => {
      if (this.socket !== sock) return;
      this.connected = true;
      this.emitConnected(true);
    });
    sock.on("data", (chunk: string) => {
      if (this.socket !== sock) return;
      this.buffer += chunk;
      let nl = this.buffer.indexOf("\n");
      while (nl >= 0) {
        const line = this.buffer.slice(0, nl).trim();
        this.buffer = this.buffer.slice(nl + 1);
        if (line)
          this.emit(this.windowId, { kind: "line", pipe: this.id, line });
        nl = this.buffer.indexOf("\n");
      }
    });
    sock.on("error", () => this.down(sock));
    sock.on("close", () => this.down(sock));
  }

  send(line: string): void {
    if (this.closed || !this.socket || !this.connected) {
      throw new Error("the runner pipe isn't open");
    }
    this.socket.write(`${line}\n`);
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    const sock = this.socket;
    this.socket = null;
    this.connected = false;
    this.buffer = "";
    if (sock) {
      sock.removeAllListeners();
      sock.destroy();
    }
  }

  private down(sock: net.Socket): void {
    if (this.socket !== sock) return;
    this.socket = null;
    this.connected = false;
    this.buffer = "";
    sock.removeAllListeners();
    sock.destroy();
    this.emitConnected(false);
  }

  private emitConnected(up: boolean): void {
    this.emit(this.windowId, { kind: "connected", pipe: this.id, up });
  }
}

export class WindowPipes {
  private readonly pipes = new Map<number, Pipe>();
  private readonly socketPath: SocketPath;
  private readonly emit: Emit;

  constructor(socketPath: SocketPath, emit: Emit) {
    this.socketPath = socketPath;
    this.emit = emit;
  }

  async open(windowId: number, pipeId: number): Promise<void> {
    this.closeWindow(windowId);
    const pipe = new Pipe(windowId, pipeId, this.emit);
    this.pipes.set(windowId, pipe);
    await pipe.open(this.socketPath);
  }

  send(windowId: number, pipeId: number, line: string): void {
    const pipe = this.pipes.get(windowId);
    if (!pipe || pipe.id !== pipeId)
      throw new Error("the runner pipe isn't open");
    pipe.send(line);
  }

  close(windowId: number, pipeId: number): void {
    if (this.pipes.get(windowId)?.id !== pipeId) return;
    this.closeWindow(windowId);
  }

  closeWindow(windowId: number): void {
    const pipe = this.pipes.get(windowId);
    if (!pipe) return;
    this.pipes.delete(windowId);
    pipe.close();
  }

  closeAll(): void {
    for (const id of Array.from(this.pipes.keys())) this.closeWindow(id);
  }
}
