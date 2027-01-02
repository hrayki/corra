import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";

export const MIN = 60 * 1000;
export const HOUR = 60 * MIN;
export const DAY = 24 * HOUR;

export const id = (kind, n) =>
  `5eed${kind}000-0000-4000-8000-${String(n).padStart(12, "0")}`;

const reads = (name, description, more = {}) => ({
  name,
  description,
  annotations: { readOnlyHint: true },
  ...more,
});
const writes = (name, description) => ({ name, description });

const LONG =
  "Looks through every recording, its notes, the people who made it and the place it was made, in every language the archive holds, and gives the ones that fit best first";

const many = Array.from({ length: 80 }, (_, i) =>
  i % 3 === 2
    ? writes(`update_${["part", "drawing", "order", "layer"][i % 4]}_${i}`, "Changes one and keeps the old version")
    : reads(`list_${["parts", "drawings", "orders", "layers"][i % 4]}_${i}`, "Lists them, newest first"),
);

const TIDE_TOOLS = [
  reads("search_notes", "Finds notes by what they say"),
  reads("read_note", "Reads one note with its pictures"),
  reads("tide_table", "Shows the tides of a week at one place"),
  reads("list_places", "Lists the places you follow"),
  writes("add_note", "Writes a new note"),
  writes("move_note", "Moves a note to another board"),
  writes("delete_note", "Deletes a note for good"),
];

export const SERVERS = [
  {
    n: 1,
    name: "tideboard",
    title: "Tideboard",
    url: "https://mcp.tideboard.example/mcp",
    sign_in: "browser",
    signed: 3 * DAY,
    tools: TIDE_TOOLS,
    off: ["delete_note"],
    projects: [1, 2],
    threads: [25],
  },
  {
    n: 2,
    name: "arza",
    url: "https://arza.example/api/mcp",
    sign_in: "token",
    tools: many,
    projects: [1],
  },
  {
    n: 3,
    name: "parcel",
    url: "https://mcp.parcel.example/",
    sign_in: "browser",
    trouble: { kind: "client", issuer: "https://login.parcel.example" },
    since: 20 * MIN,
    projects: [5],
  },
  {
    n: 4,
    name: "ledger",
    url: "https://ledger.example/mcp",
    sign_in: "browser",
    signed: 40 * DAY,
    trouble: { kind: "sign_in" },
    since: 50 * MIN,
    tools: [
      reads("read_invoices", "Reads invoices of a month"),
      writes("send_invoice", "Sends an invoice to its customer"),
    ],
    projects: [2],
    threads: [26],
  },
  {
    n: 5,
    name: "lanternfish",
    url: "https://tools.lanternfish.example/mcp",
    sign_in: "none",
    trouble: { kind: "away", why: "the server answered HTTP 502" },
    since: 3 * HOUR,
    answered: 4 * HOUR,
    tools: [reads("depth_at", "Gives the depth at a point")],
    projects: [3],
  },
  {
    n: 6,
    name: "quiet",
    url: "https://quiet.example/mcp",
    sign_in: "none",
    tools: [],
  },
  {
    n: 7,
    name: "recordings-of-the-northern-coast",
    url: "https://recordings-of-the-northern-coast.archive.institute.example/collections/north/mcp/v2",
    sign_in: "browser",
    signed: 2 * HOUR,
    client_id: "app_7f3a91c2d8e64b05a7719d3c5e2f8b60.institute.example",
    tools: [
      reads("search_every_recording_with_its_notes_and_places", LONG),
      writes("correct_the_transcript_of_one_recording", LONG),
    ],
    projects: [4],
    threads: [27, 29],
  },
  {
    n: 8,
    name: "quarry",
    url: "https://quarry.example/mcp",
    sign_in: "token",
    trouble: { kind: "token" },
    since: 2 * DAY,
    tools: [reads("stock", "Gives what is in stock")],
    projects: [7],
  },
  {
    n: 9,
    name: "sketches",
    url: "https://sketches.example/mcp",
    sign_in: "browser",
    trouble: { kind: "sign_in" },
    since: 2 * MIN,
    failed: "you said no there",
  },
  {
    n: 10,
    name: "soundings",
    url: "https://soundings.example/mcp?key=[hidden]",
    sign_in: "browser",
    signed: 5 * DAY,
    wants: ["charts.write"],
    tools: [
      reads("find_chart", "Finds the chart of a place"),
      writes("correct_chart", "Corrects a depth on a chart"),
    ],
    projects: [1],
  },
  {
    n: 11,
    name: "moorings",
    url: "https://moorings.example/mcp",
    sign_in: "none",
    trouble: { kind: "sign_in" },
    since: 6 * MIN,
  },
];

const BRIDGE = `
  let count = 1
  const waiting = new Map()
  const say = (m) => parent.postMessage({ jsonrpc: '2.0', ...m }, '*')
  const ask = (method, params) => new Promise((ok, no) => { const id = count++; waiting.set(id, [ok, no]); say({ id, method, params }) })
  const on = {}
  addEventListener('message', (e) => {
    const m = e.data
    if (m?.jsonrpc !== '2.0') return
    if (m.method) return on[m.method]?.(m.params)
    const [ok, no] = waiting.get(m.id) ?? []
    waiting.delete(m.id)
    if (m.error) no?.(new Error(m.error.message)); else ok?.(m.result)
  })
  const look = (c) => { for (const [k, v] of Object.entries(c?.styles?.variables ?? {})) document.documentElement.style.setProperty(k, v) }
  on['ui/notifications/host-context-changed'] = look
  const start = async () => {
    const r = await ask('ui/initialize', { appInfo: { name: 'Tideboard', version: '1' }, appCapabilities: {}, protocolVersion: '2026-01-26' })
    look(r.hostContext)
    say({ method: 'ui/notifications/initialized' })
  }`;

const STYLE = `
  body { margin: 0; font: 14px/1.5 var(--font-sans, sans-serif); color: var(--color-text-primary); background: var(--color-background-primary) }
  button { font: inherit; padding: 6px 12px; border: 1px solid var(--color-border-primary); border-radius: 8px; background: var(--color-background-tertiary); color: inherit; cursor: pointer }`;

const TIDES = `<!doctype html><title>Tides</title><style>${STYLE}
  main { padding: 16px 18px } h1 { font-size: 15px; margin: 0 } p { margin: 2px 0 14px; color: var(--color-text-secondary) }
  svg { display: block; width: 100%; height: 150px } .row { display: flex; gap: 8px; margin-top: 14px; flex-wrap: wrap }
</style><main><h1 id="place">Tides</h1><p id="about">Waiting for the table</p><svg viewBox="0 0 700 150" preserveAspectRatio="none"><path id="wave" fill="none" stroke="var(--color-ring-primary)" stroke-width="2.5"/></svg>
<div class="row"><button id="next">Next week</button><button id="map">Open the map</button><button id="tell">Plan around low tide</button></div></main><script>${BRIDGE}
  const draw = (r) => {
    const t = r?.structuredContent
    if (!t) return
    place.textContent = t.place
    about.textContent = t.week
    wave.setAttribute('d', t.heights.map((h, i) => (i ? 'L' : 'M') + (i * 700) / (t.heights.length - 1) + ' ' + (140 - h * 26)).join(' '))
  }
  on['ui/notifications/tool-result'] = draw
  next.onclick = () => ask('tools/call', { name: 'tide_table', arguments: { week: 2 } }).then(draw, (e) => { about.textContent = e.message })
  map.onclick = () => ask('ui/open-link', { url: 'https://tideboard.example/map/skagen?layer=depth' }).catch(() => {})
  tell.onclick = () => ask('ui/message', { role: 'user', content: [{ type: 'text', text: 'Plan the survey around low tide on Thursday.' }] }).catch(() => {})
  start()
</script>`;

const TALL = `<!doctype html><title>Places</title><style>${STYLE} li { padding: 10px 18px; border-bottom: 1px solid var(--color-border-primary) } ul { list-style: none; margin: 0; padding: 0 }</style><ul id="all"></ul><script>${BRIDGE}
  all.innerHTML = Array.from({ length: 400 }, (_, i) => '<li>Place ' + (i + 1) + '</li>').join('')
  start()
</script>`;

const SLOW = `<!doctype html><title>Depths</title><style>${STYLE}</style><script>setTimeout(() => { document.body.innerHTML = '<p style="padding:16px 18px;margin:0">Here at last.</p>' }, 9000)</script>`;
const EMPTY = `<!doctype html><title>Broken</title><style>body{margin:0}</style><script>throw new Error('no such thing')</script>`;
const ASKS = `<!doctype html><title>Plan</title><style>${STYLE}</style><p style="padding:16px 18px;margin:0">Point the camera at a chart to read it.</p><script>${BRIDGE}
  start()
</script>`;

function tone() {
  const rate = 8000;
  const n = rate * 2;
  const b = Buffer.alloc(44 + n);
  b.write("RIFF", 0);
  b.writeUInt32LE(36 + n, 4);
  b.write("WAVEfmt ", 8);
  b.writeUInt32LE(16, 16);
  b.writeUInt16LE(1, 20);
  b.writeUInt16LE(1, 22);
  b.writeUInt32LE(rate, 24);
  b.writeUInt32LE(rate, 28);
  b.writeUInt16LE(1, 32);
  b.writeUInt16LE(8, 34);
  b.write("data", 36);
  b.writeUInt32LE(n, 40);
  for (let i = 0; i < n; i++)
    b[44 + i] = 128 + Math.round(40 * Math.sin((i * 2 * Math.PI * 330) / rate));
  return b;
}

const files = new Map<string, Buffer>();
const file = (bytes: Buffer | string, media_type: string, name?: string) => {
  const data = Buffer.from(bytes);
  const sha256 = createHash("sha256").update(data).digest("hex");
  files.set(sha256, data);
  return { media_type, sha256, size: data.length, ...(name && { name }) };
};
const PAGE = "text/html;profile=mcp-app";
const picture = fs.readFileSync(
  path.join(import.meta.dirname, "../../web/public/icon-512.png"),
);

const tool = (name, input, output, more = {}) => ({
  name,
  input,
  output,
  status: "completed",
  ...more,
});

const week = {
  content: [{ type: "text", text: "Tides at Skagen, 4 to 10 May." }],
  structuredContent: {
    place: "Skagen",
    week: "4 to 10 May, in metres above chart datum",
    heights: Array.from({ length: 85 }, (_, i) =>
      Number((2.4 + 1.7 * Math.sin(i / 1.98) + 0.5 * Math.sin(i / 11)).toFixed(2)),
    ),
  },
};

const page = (title, html, more = {}) => ({
  page: {
    server: "tideboard",
    tool: "tide_table",
    title,
    uri: "ui://tideboard/page",
    html: typeof html === "string" ? file(html, PAGE) : html,
    input: { place: "skagen" },
    result: file(JSON.stringify(week), "application/json"),
    status: "completed",
    ...more,
  },
});

const FIELDS = [
  { label: "Title", kind: "text", required: true, default: ["Survey at Skagen"] },
  {
    label: "Board",
    kind: "one",
    required: true,
    options: ["Field work", "Ideas", "Archive"].map((label) => ({ label })),
  },
  { label: "Date", kind: "date", required: true },
  { label: "People", kind: "whole_number", required: false, min: 1, max: 12, about: "Between 1 and 12." },
  { label: "Contact", kind: "email", required: false },
  {
    label: "Gear",
    kind: "many",
    required: false,
    options: ["Tide gauge", "Drone", "Camera", "Dry suits"].map((label) => ({ label })),
    default: ["Tide gauge"],
  },
  {
    label: "Boat",
    kind: "one",
    required: false,
    options: [
      { label: "Lille My", about: "Six people, slow, goes in any weather." },
      { label: "Ternen", about: "Three people, fast, needs calm water." },
    ],
  },
  { label: "Notes", kind: "text", required: false, max: 2000 },
  { label: "Tell everyone on the board", kind: "yes_no", required: false, default: ["Yes"] },
];

const question = (text) => ({
  question: text,
  options: [],
  multi_select: false,
});

const asks = (form, questions) => ({
  type: "question",
  questions,
  form: { server: "tideboard", fields: [], ...form },
});

type Turn = {
  text: string;
  items: Record<string, any>[];
  request?: { type: string } & Record<string, unknown>;
  open?: boolean;
};

type SeedThread = {
  n: number;
  project: number;
  title: string;
  status: string;
  ago: number;
  turns: Turn[];
  hidden?: number;
  pinned?: number;
  settled?: number;
  startedBy?: number;
};

export const SERVER_THREADS: SeedThread[] = [
  {
    n: 30,
    project: 1,
    title: "Plan the survey around the tides",
    status: "idle",
    ago: 4 * MIN,
    turns: [
      {
        text: "When can we survey at Skagen? Use the notes from last year.",
        items: [
          { text: "I'll read last year's notes first, then the tide table." },
          tool("tideboard.search_notes", { query: "survey skagen" }, "Three notes, with the recording and the plan.", {
            images: [{ type: "stored_image", ...file(picture, "image/png", "gauge.png") }],
            parts: [
              { type: "sound", file: file(tone(), "audio/wav", "harbour.wav") },
              { type: "file", uri: "tideboard://files/plan", file: file("plan\n".repeat(4000), "application/pdf", "survey-plan-2026.pdf") },
              {
                type: "link",
                uri: "https://tideboard.example/boards/field-work/notes/survey-at-skagen",
                name: "Survey at Skagen",
                description: "What went wrong last year and what to bring.",
              },
            ],
          }),
          page("Tides", TIDES),
          { text: "Thursday morning is best. Low tide is at 9:40 and the wind is light." },
        ],
      },
    ],
  },
  {
    n: 31,
    project: 1,
    title: "Write up the survey",
    status: "waiting",
    ago: 3 * MIN,
    turns: [
      {
        text: "Put the survey on our board.",
        items: [tool("tideboard.add_note", { title: "Survey at Skagen" }, null, { status: "running" })],
        request: asks({ message: "Add this note to a board", fields: FIELDS }, FIELDS.map((f) => question(f.label))),
        open: true,
      },
    ],
  },
  {
    n: 32,
    project: 1,
    title: "Pay for the harbour berth",
    status: "waiting",
    ago: 2 * MIN,
    turns: [
      {
        text: "Book a berth for Thursday.",
        items: [tool("tideboard.add_note", { title: "Berth" }, null, { status: "running" })],
        request: asks(
          {
            message: "Pay for the berth to keep it",
            url: "https://pay.skagen-harbour.example/berths/thursday?order=8841&return=tideboard",
          },
          [question("Pay for the berth to keep it")],
        ),
        open: true,
      },
    ],
  },
  {
    n: 33,
    project: 2,
    title: "Send the invoices of April",
    status: "idle",
    ago: 10 * MIN,
    turns: [
      {
        text: "Send the invoices of April.",
        items: [
          tool("ledger.read_invoices", { month: "2026-04" }, "ledger needs the user to sign in again. Don't call it again until the user says it's done.", {
            status: "failed",
            error: true,
          }),
          { text: "The ledger wants a new sign-in, so nothing was sent yet. Tell me once you signed in." },
        ],
      },
    ],
  },
  {
    n: 35,
    project: 1,
    title: "Check the drawings of the new gauge",
    status: "running",
    ago: 1 * MIN,
    turns: [
      {
        text: "Compare the new drawings with last year's.",
        items: [
          { text: "I'll read every layer first." },
          tool("arza.list_drawings_1", { project: "gauge" }, "214 drawings."),
          tool("arza.list_layers_3", { file: "gauge-2026.dwg" }, null, { status: "running" }),
        ],
        open: true,
      },
    ],
  },
  {
    n: 34,
    project: 1,
    title: "Pages of every kind",
    status: "idle",
    ago: 30 * MIN,
    turns: [
      {
        text: "Show me all of them.",
        items: [
          { text: "A long one:" },
          page("Places", TALL),
          { text: "A slow one:" },
          page("Depths", SLOW),
          { text: "A broken one:" },
          page("Currents", EMPTY),
          { text: "One that is gone:" },
          page("Winds", { media_type: PAGE, sha256: "0".repeat(64), size: 10 }),
          { text: "One that asks for the camera:" },
          page("Read a chart", ASKS, { rules: { connect: [], resources: [], frames: [], base: [], permissions: ["camera"] } }),
        ],
      },
    ],
  },
];

export function putServers(db, stateDir: string, now: number) {
  const put = db.prepare(
    "INSERT INTO mcp_servers (id, name, url, sign_in, key, client_id, signed_in_at, lists, answered_at, trouble, sign_in_failed, wants_more) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  );
  for (const s of SERVERS) {
    const sid = id("e", s.n);
    db.prepare("DELETE FROM mcp_servers WHERE id = ? OR name = ?").run(sid, s.name);
    const lists = s.tools && { name: s.name, title: s.title, tools: s.tools };
    put.run(
      sid,
      s.name,
      s.url,
      s.sign_in,
      id("f", s.n),
      s.client_id ?? null,
      s.signed ? now - s.signed : null,
      lists ? JSON.stringify(lists) : null,
      lists ? now - (s.answered ?? 6 * MIN) : null,
      s.trouble ? JSON.stringify({ ...s.trouble, since: now - s.since! }) : null,
      s.failed ?? null,
      s.wants ? JSON.stringify({ since: now - 30 * MIN, scopes: s.wants }) : null,
    );
    for (const name of s.off ?? [])
      db.prepare("INSERT INTO mcp_tools_off (server, tool) VALUES (?, ?)").run(sid, name);
    const give = db.prepare("INSERT INTO mcp_given (server, project, thread) VALUES (?, ?, ?)");
    for (const n of s.projects ?? []) give.run(sid, id("b", n), null);
    for (const n of s.threads ?? []) give.run(sid, null, id("c", n));
  }
  for (const [sha256, bytes] of files) {
    const dir = path.join(stateDir, "data", "blobs", sha256.slice(0, 2));
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, sha256), bytes);
    db.prepare("INSERT OR IGNORE INTO blobs (sha256, size, created_at) VALUES (?, ?, ?)").run(sha256, bytes.length, now);
  }
}

export function putServerFiles(db, thread: string, seq: number, event) {
  const said = JSON.stringify(event);
  for (const sha256 of files.keys())
    if (said.includes(sha256))
      db.prepare("INSERT OR IGNORE INTO event_blobs (thread, seq, blob) VALUES (?, ?, ?)").run(thread, seq, sha256);
}
