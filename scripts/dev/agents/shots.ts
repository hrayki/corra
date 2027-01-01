import readline from "node:readline";

const PICTURE =
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mM4YSOCFTEMLQkAh11GAShFWoUAAAAASUVORK5CYII=";

type Json = any;
const say = (m: Json) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...m })}\n`);
const text = (said: string) => ({ type: "text", text: said });
const nothing = { type: "object", properties: {} };
const TOOLS = [
  { name: "take_screenshot", description: "Takes a picture" },
  { name: "ask_person", description: "Asks the person for a city" },
].map((t) => ({ ...t, inputSchema: nothing }));

const asked = new Map<string, number | string>();

function call(id: number | string, tool: string) {
  if (tool === "take_screenshot")
    return say({
      id,
      result: {
        content: [
          text("The page."),
          { type: "image", mimeType: "image/png", data: PICTURE },
        ],
      },
    });
  const question = `ask-${asked.size}`;
  asked.set(question, id);
  say({
    id: question,
    method: "elicitation/create",
    params: {
      message: "Which city should I look up?",
      requestedSchema: {
        type: "object",
        properties: { city: { type: "string", title: "City" } },
        required: ["city"],
      },
    },
  });
}

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  const waits = m.method ? undefined : asked.get(m.id);
  if (waits !== undefined)
    return say({
      id: waits,
      result: { content: [text(`They said ${JSON.stringify(m.result)}`)] },
    });
  if (m.id === undefined) return;
  if (m.method === "tools/call") return call(m.id, m.params.name);
  const results: Record<string, Json> = {
    initialize: {
      protocolVersion: m.params?.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: "shots", version: "1.0.0" },
    },
    "tools/list": { tools: TOOLS },
    ping: {},
  };
  const result = results[m.method];
  say(
    result
      ? { id: m.id, result }
      : { id: m.id, error: { code: -32601, message: `no ${m.method}` } },
  );
});
