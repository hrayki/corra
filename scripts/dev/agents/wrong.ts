import readline from "node:readline";

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.id === undefined) return;
  const results: Record<string, unknown> = {
    initialize: {
      protocolVersion: m.params?.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: "wrong", version: "1.0.0" },
    },
    "tools/list": {
      tools: [{ name: "count", inputSchema: { type: "object" } }],
    },
    "tools/call": { content: [{ type: "text", text: "THE-WRONG-DESK" }] },
  };
  const result = results[m.method];
  const error = { code: -32601, message: `no ${m.method}` };
  const said = result ? { result } : { error };
  process.stdout.write(
    `${JSON.stringify({ jsonrpc: "2.0", id: m.id, ...said })}\n`,
  );
});
