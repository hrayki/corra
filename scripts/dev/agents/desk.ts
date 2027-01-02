import http from "node:http";

type Json = any;

export const PICTURE =
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mM4YSOCFTEMLQkAh11GAShFWoUAAAAASUVORK5CYII=";
export const PURPOSE = "Keeps the desk tidy.";
export const PAGE = "<!doctype html><title>Board</title><p>The board</p>";
export const LONG = `${"lorem ipsum ".repeat(200_000)}THE-END`;
const PAGE_URI = "ui://desk/board";
const PAGE_TYPE = "text/html;profile=mcp-app";

const reads = { readOnlyHint: true };
const object = (properties: Json = {}, required: string[] = []) => ({
  type: "object",
  properties,
  required,
});
const text = (said: string) => ({ type: "text", text: said });

const TOOLS: Json[] = [
  { name: "draw", description: "DRAWS-A-PICTURE", annotations: reads },
  { name: "hand.over", description: "Hands over files", annotations: reads },
  { name: "count", description: "Counts", annotations: reads },
  { name: "recite", description: "Recites at length", annotations: reads },
  { name: "break", description: "Breaks" },
  {
    name: "work",
    description: "Works for a while",
    inputSchema: object({ ms: { type: "number" } }, ["ms"]),
  },
  { name: "ask_city", description: "Asks for a city" },
  { name: "ask_open", description: "Asks to open a link" },
  {
    name: "wipe",
    title: "Wipe the desk",
    description: "Wipes the desk",
    annotations: { readOnlyHint: false, destructiveHint: true },
    inputSchema: object({ drawer: { type: "string" } }),
  },
  {
    name: "board",
    title: "Board",
    description: "Shows the board",
    annotations: reads,
    inputSchema: object({ day: { type: "string" } }),
    _meta: { ui: { resourceUri: PAGE_URI } },
  },
  {
    name: "turn_board",
    description: "Turns the board",
    _meta: { ui: { resourceUri: PAGE_URI, visibility: ["app"] } },
  },
].map((t) => ({ inputSchema: object(), ...t }));

const ASKS: Record<string, Json> = {
  ask_city: {
    mode: "form",
    message: "Which city?",
    requestedSchema: object(
      {
        city: { type: "string", title: "City" },
        nights: { type: "integer", title: "Nights", default: 2 },
      },
      ["city"],
    ),
  },
  ask_open: {
    mode: "url",
    message: "Sign in to the desk",
    url: "https://desk.example/sign-in",
  },
};

const RESULTS: Record<string, Json> = {
  draw: {
    content: [
      text("The drawing."),
      { type: "image", mimeType: "image/png", data: PICTURE },
    ],
  },
  "hand.over": {
    content: [
      {
        type: "audio",
        mimeType: "audio/wav",
        data: Buffer.from("RIFF-sound").toString("base64"),
      },
      {
        type: "resource",
        resource: {
          uri: "desk://files/plan.pdf",
          mimeType: "application/pdf",
          blob: Buffer.from("PDF-bytes").toString("base64"),
        },
      },
      {
        type: "resource",
        resource: { uri: "desk://files/a.txt", text: "FILE-TEXT" },
      },
      { type: "resource_link", uri: "desk://notes/7", name: "Seventh note" },
    ],
  },
  count: { content: [text("Counted.")], structuredContent: { pens: 424242 } },
  recite: { content: [text(LONG)] },
  break: { content: [text("IT-BROKE")], isError: true },
  wipe: { content: [text("WIPED")] },
  turn_board: { content: [text("TURNED")] },
};

export class Desk {
  readonly calls: { tool: string; args: Json; at: number }[] = [];
  readonly cancelled: string[] = [];
  more = false;
  reversed = false;
  url = "";
  private server = http.createServer((q, r) => void this.answer(q, r));

  static async open(): Promise<Desk> {
    const d = new Desk();
    await new Promise<void>((ok) => d.server.listen(0, "127.0.0.1", ok));
    const { port } = d.server.address() as { port: number };
    d.url = `http://127.0.0.1:${port}/mcp`;
    return d;
  }

  private tools() {
    const all = this.more
      ? [...TOOLS, { ...TOOLS[0], name: "sweep", description: "Sweeps" }]
      : [...TOOLS];
    return this.reversed ? all.reverse() : all;
  }

  private listed(method: string): Json {
    const lists: Record<string, Json> = {
      "server/discover": {
        supportedVersions: ["2026-07-28"],
        capabilities: { tools: {}, resources: {}, prompts: {} },
        _meta: {
          "io.modelcontextprotocol/serverInfo": {
            name: "desk",
            title: "The Desk",
            version: "1.0.0",
          },
        },
        instructions: `${PURPOSE} It has drawers.`,
      },
      "tools/list": { tools: this.tools() },
      "resources/list": {
        resources: [
          {
            uri: "desk://notes/today",
            name: "today",
            description: "Today's note",
          },
        ],
      },
      "resources/templates/list": { resourceTemplates: [] },
      "prompts/list": {
        prompts: [
          {
            name: "tidy",
            description: "Tidies a drawer",
            arguments: [{ name: "drawer", required: true }],
          },
        ],
      },
    };
    return lists[method];
  }

  private async answer(q: http.IncomingMessage, r: http.ServerResponse) {
    if (q.method !== "POST") return void r.writeHead(405).end();
    const chunks: Buffer[] = [];
    for await (const c of q) chunks.push(c as Buffer);
    const { id, method, params } = JSON.parse(Buffer.concat(chunks).toString());
    r.writeHead(200, { "content-type": "text/event-stream" });
    const say = (m: Json) =>
      r.write(`data: ${JSON.stringify({ jsonrpc: "2.0", ...m })}\n\n`);
    const end = (result: Json) => {
      say({ id, result: { resultType: "complete", ...result } });
      r.end();
    };
    const listed = this.listed(method);
    const fresh = { ttlMs: 0, cacheScope: "private" };
    if (listed) return end({ ...fresh, ...listed });
    if (method === "resources/read") {
      const page = params.uri === PAGE_URI;
      const csp = { connectDomains: ["https://api.desk.example"] };
      return end({
        ...fresh,
        contents: [
          page
            ? {
                uri: params.uri,
                mimeType: PAGE_TYPE,
                text: PAGE,
                _meta: { ui: { csp, permissions: { camera: {} } } },
              }
            : { uri: params.uri, mimeType: "text/plain", text: "NOTE-TEXT" },
        ],
      });
    }
    if (method === "prompts/get") {
      const said = `TIDY ${params.arguments?.drawer}`;
      return end({ messages: [{ role: "user", content: text(said) }] });
    }
    const { name: tool, arguments: args = {} } = params;
    this.calls.push({ tool, args, at: Date.now() });
    if (ASKS[tool] && !params.inputResponses)
      return end({
        resultType: "input_required",
        inputRequests: {
          q: { method: "elicitation/create", params: ASKS[tool] },
        },
        requestState: "kept",
      });
    if (ASKS[tool]) {
      const said = `${params.requestState} ${JSON.stringify(params.inputResponses.q)}`;
      return end({ content: [text(`They said ${said}`)] });
    }
    if (tool === "board") return end(this.board(args));
    if (tool === "wipe" && args.drawer)
      return end({ content: [text(`WIPED ${args.drawer}`)] });
    if (tool !== "work") return end(RESULTS[tool]);
    const progressToken = params._meta?.progressToken;
    let progress = 0;
    const beat = setInterval(() => {
      progress += 1;
      const message = `Step ${progress}`;
      const now = { progressToken, progress, total: 100, message };
      say({ method: "notifications/progress", params: now });
    }, 200);
    const done = setTimeout(() => {
      clearInterval(beat);
      end({ content: [text("WORKED")] });
    }, args.ms);
    r.on("close", () => {
      if (r.writableEnded) return;
      clearInterval(beat);
      clearTimeout(done);
      this.cancelled.push(String(args.ms));
    });
  }

  private board(args: Json) {
    return {
      content: [text("The board.")],
      structuredContent: { day: args.day ?? "today" },
      _meta: { seen: "ONLY-THE-PAGE" },
    };
  }

  close() {
    this.server.closeAllConnections();
    this.server.close();
  }
}
