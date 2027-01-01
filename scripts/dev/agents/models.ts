import http from "node:http";

export type Call =
  | { do: "run"; command: string; left: boolean; asks: boolean }
  | { do: "write"; path: string; text: string }
  | { do: "look"; path: string }
  | { do: "agent"; name: string; prompt: string }
  | { do: "wonder"; question: string; options: string[] };

export type Reply = ({ calls: Call[] } | { text: string }) & {
  tokens?: number;
};

export type Seen = { users: string[]; calls: number; whole: string };

type Json = any;
type Wire = {
  fits: (url: string) => boolean;
  read: (body: Json) => Seen;
  tools: (body: Json) => Json[];
  write: (reply: Reply, n: number, body: Json) => string;
};

const steps = (text: string) =>
  [...text.matchAll(/(?:^|content=)do: (.+)$/gm)].map((m) => m[1].trim());

export const program = (...lines: string[]) =>
  lines.map((l) => `do: ${l}`).join("\n");

function call(step: string): Call | null {
  const [verb, ...rest] = step.split(" ");
  const after = rest.join(" ");
  switch (verb) {
    case "run":
    case "leave":
    case "ask":
      return {
        do: "run",
        command: after,
        left: verb === "leave",
        asks: verb === "ask",
      };
    case "write":
      return { do: "write", path: rest[0], text: rest.slice(1).join(" ") };
    case "look":
      return { do: "look", path: after };
    case "wonder": {
      const [question, ...options] = after.split(" | ");
      return { do: "wonder", question, options };
    }
    case "agent": {
      const [name, inner] = after.split(" | ");
      return { do: "agent", name, prompt: program(...inner.split(" ; ")) };
    }
  }
  return null;
}

export function decide(seen: Seen): Reply {
  if (seen.users.at(-1)?.startsWith("Write a short title"))
    return { text: "Scripted thread" };
  const plan = steps(seen.users.at(-1) ?? "");
  const calls = plan.map(call);
  const next = calls.filter((c) => c !== null)[seen.calls];
  if (next) return { calls: [next] };
  const last = plan.at(-1) ?? "";
  if (last.startsWith("say ")) return { text: last.slice(4) };
  if (last.startsWith("fill "))
    return { text: "Filled.", tokens: Number(last.slice(5)) };
  if (last === "recall") {
    const words = seen.users.flatMap((u) =>
      steps(u).flatMap((s) => /^remember (\w+)/.exec(s)?.[1] ?? []),
    );
    return { text: `I remember ${words.join(" ") || "nothing"}.` };
  }
  return { text: "Done." };
}

const sse = (events: [string | null, Json][]) =>
  events
    .map(
      ([name, data]) =>
        `${name ? `event: ${name}\n` : ""}data: ${typeof data === "string" ? data : JSON.stringify(data)}\n\n`,
    )
    .join("");

const texts = (content: Json): string =>
  typeof content === "string"
    ? content
    : (content ?? [])
        .map((c: Json) => c.text ?? "")
        .filter(Boolean)
        .join("\n");

const seen = (turns: { user?: string; calls?: number }[], body: Json): Seen => {
  const users: string[] = [];
  let calls = 0;
  for (const t of turns) {
    if (t.user?.trim()) {
      users.push(t.user);
      if (steps(t.user).length) calls = 0;
    }
    calls += t.calls ?? 0;
  }
  return { users, calls, whole: JSON.stringify(body) };
};

const anthropic: Wire = {
  fits: (url) => url.startsWith("/v1/messages"),
  tools: (b) => b.tools ?? [],
  read: (b) =>
    seen(
      b.messages.map((m: Json) => ({
        user: m.role === "user" ? texts(m.content) : undefined,
        calls: Array.isArray(m.content)
          ? m.content.filter((c: Json) => c.type === "tool_use").length
          : 0,
      })),
      b,
    ),
  write: (reply, n, b) => {
    const block =
      "text" in reply
        ? { type: "text", text: reply.text }
        : (() => {
            const c = reply.calls[0];
            const id = `toolu_${n}`;
            const tool = (name: string, input: Json) => ({
              type: "tool_use",
              id,
              name,
              input,
            });
            if (c.do === "run")
              return tool("Bash", {
                command: c.command,
                description: "Run it",
                run_in_background: c.left,
              });
            if (c.do === "write")
              return tool("Write", { file_path: c.path, content: c.text });
            if (c.do === "look") return tool("Read", { file_path: c.path });
            if (c.do === "wonder")
              return tool("AskUserQuestion", {
                questions: [
                  {
                    question: c.question,
                    header: "Choice",
                    multiSelect: false,
                    options: c.options.map((label) => ({
                      label,
                      description: label,
                    })),
                  },
                ],
              });
            return tool("Agent", {
              description: c.name,
              prompt: c.prompt,
              subagent_type: "general-purpose",
              run_in_background: true,
            });
          })();
    const usage = { input_tokens: reply.tokens ?? 900, output_tokens: 20 };
    const started =
      block.type === "text"
        ? { type: "text", text: "" }
        : { ...block, input: {} };
    const delta =
      block.type === "text"
        ? { type: "text_delta", text: (block as Json).text }
        : {
            type: "input_json_delta",
            partial_json: JSON.stringify((block as Json).input),
          };
    const events: Json[] = [
      {
        type: "message_start",
        message: {
          id: `msg_${n}`,
          type: "message",
          role: "assistant",
          model: b.model,
          content: [],
          stop_reason: null,
          stop_sequence: null,
          usage,
        },
      },
      { type: "content_block_start", index: 0, content_block: started },
      { type: "content_block_delta", index: 0, delta },
      { type: "content_block_stop", index: 0 },
      {
        type: "message_delta",
        delta: {
          stop_reason: block.type === "text" ? "end_turn" : "tool_use",
          stop_sequence: null,
        },
        usage,
      },
      { type: "message_stop" },
    ];
    return sse(events.map((e) => [e.type, e]));
  },
};

const patch = (path: string, text: string) =>
  `*** Begin Patch\n*** Add File: ${path}\n+${text}\n*** End Patch\n`;

const responses: Wire = {
  fits: (url) => url.startsWith("/v1/responses"),
  tools: (b) =>
    [
      ...(b.tools ?? []),
      ...(b.input ?? []).flatMap((i: Json) => i.tools ?? []),
    ].flatMap((t: Json) => t.tools ?? [t]),
  read: (b) =>
    seen(
      (b.input ?? []).map((i: Json) => ({
        user:
          (i.type === "message" && i.role === "user") ||
          i.type === "agent_message"
            ? texts(
                i.content.map((c: Json) => ({
                  text: c.text ?? c.encrypted_content,
                })),
              )
            : undefined,
        calls: ["function_call", "custom_tool_call"].includes(i.type) ? 1 : 0,
      })),
      b,
    ),
  write: (reply, n) => {
    const item = (() => {
      if ("text" in reply)
        return {
          type: "message",
          role: "assistant",
          id: `msg_${n}`,
          content: [{ type: "output_text", text: reply.text }],
        };
      const c = reply.calls[0];
      const script = (js: string) => ({
        type: "custom_tool_call",
        id: `ctc_${n}`,
        call_id: `call_${n}`,
        name: "exec",
        input: js,
      });
      const given = (v: Json) => JSON.stringify(v);
      if (c.do === "run") {
        const args = {
          cmd: c.command,
          yield_time_ms: c.left ? 250 : 30_000,
          ...(c.asks
            ? {
                sandbox_permissions: "require_escalated",
                justification: "May I?",
              }
            : {}),
        };
        return script(`text(await tools.exec_command(${given(args)}))`);
      }
      if (c.do === "write")
        return script(
          `text(await tools.apply_patch(${given(patch(c.path, c.text))}))`,
        );
      if (c.do === "look")
        return script(
          `image(await tools.view_image(${given({ path: c.path })}))`,
        );
      if (c.do === "wonder")
        return {
          type: "function_call",
          id: `fc_${n}`,
          call_id: `call_${n}`,
          namespace: "functions",
          name: "request_user_input_async",
          arguments: given({
            questions: [{ title: c.question, options: c.options }],
          }),
        };
      return {
        type: "function_call",
        id: `fc_${n}`,
        call_id: `call_${n}`,
        namespace: "collaboration",
        name: "spawn_agent",
        arguments: given({
          task_name: c.name.toLowerCase(),
          message: c.prompt,
          fork_turns: "none",
        }),
      };
    })();
    const usage = {
      input_tokens: reply.tokens ?? 900,
      input_tokens_details: null,
      output_tokens: 20,
      output_tokens_details: null,
      total_tokens: (reply.tokens ?? 900) + 20,
    };
    return sse([
      [
        "response.created",
        { type: "response.created", response: { id: `resp_${n}` } },
      ],
      [
        "response.output_item.done",
        { type: "response.output_item.done", output_index: 0, item },
      ],
      [
        "response.completed",
        { type: "response.completed", response: { id: `resp_${n}`, usage } },
      ],
    ]);
  },
};

const gemini: Wire = {
  fits: (url) => url.includes(":streamGenerateContent"),
  tools: (b) =>
    (b.tools ?? []).flatMap((t: Json) => t.functionDeclarations ?? []),
  read: (b) =>
    seen(
      (b.contents ?? []).map((c: Json) => {
        const said = c.role === "user" ? texts(c.parts) : "";
        const asked = [
          ...said.matchAll(/<USER_REQUEST>\s*([^]*?)\s*<\/USER_REQUEST>/g),
        ].map((m) => m[1]);
        return {
          user: asked.join("\n") || (steps(said).length ? said : undefined),
          calls: (c.parts ?? []).filter((p: Json) => p.functionCall).length,
        };
      }),
      b,
    ),
  write: (reply) => {
    const part = (() => {
      if ("text" in reply) return { text: reply.text };
      const c = reply.calls[0];
      const tool = (name: string, args: Json) => ({
        functionCall: { name, args },
      });
      if (c.do === "run")
        return tool("run_command", {
          CommandLine: c.command,
          WaitMsBeforeAsync: c.left ? 500 : 10_000,
          IsDaemon: c.left,
          toolSummary: "Command",
        });
      if (c.do === "write")
        return tool("write_file", {
          Path: c.path,
          Content: c.text,
          Overwrite: true,
        });
      if (c.do === "look") return tool("read_file", { Path: c.path });
      if (c.do === "wonder")
        return tool("ask_question", {
          questions: [
            {
              question: c.question,
              options: c.options,
              is_multi_select: false,
            },
          ],
        });
      return tool("invoke_subagent", {
        TypeName: "self",
        Role: c.name,
        Prompt: c.prompt,
      });
    })();
    return sse([
      [
        null,
        {
          candidates: [
            {
              content: { role: "model", parts: [part] },
              finishReason: "STOP",
              index: 0,
            },
          ],
          usageMetadata: {
            promptTokenCount: reply.tokens ?? 900,
            candidatesTokenCount: 20,
            totalTokenCount: (reply.tokens ?? 900) + 20,
          },
          modelVersion: "gemini-4-hydrogen",
        },
      ],
    ]);
  },
};

const chat: Wire = {
  fits: (url) => url.startsWith("/v1/chat/completions"),
  tools: (b) => (b.tools ?? []).map((t: Json) => t.function),
  read: (b) =>
    seen(
      b.messages.map((m: Json) => ({
        user: m.role === "user" ? texts(m.content) : undefined,
        calls: m.tool_calls?.length ?? 0,
      })),
      b,
    ),
  write: (reply, n, b) => {
    const base = {
      id: `chat_${n}`,
      object: "chat.completion.chunk",
      created: 1,
      model: b.model,
    };
    const delta = (() => {
      if ("text" in reply) return { role: "assistant", content: reply.text };
      const c = reply.calls[0];
      const tool = (name: string, args: Json) => ({
        role: "assistant",
        tool_calls: [
          {
            index: 0,
            id: `call_${n}`,
            type: "function",
            function: { name, arguments: JSON.stringify(args) },
          },
        ],
      });
      if (c.do === "run")
        return tool("shell", {
          command: c.command,
          ...(c.left ? { background: true } : {}),
        });
      if (c.do === "write")
        return tool("write", { path: c.path, content: c.text });
      if (c.do === "look") return tool("read", { path: c.path });
      if (c.do === "wonder")
        return tool("question", {
          questions: [
            {
              question: c.question,
              header: "Choice",
              options: c.options.map((label) => ({
                label,
                description: label,
              })),
            },
          ],
        });
      return tool("subagent", {
        agent: "general",
        description: c.name,
        prompt: c.prompt,
      });
    })();
    return sse([
      [null, { ...base, choices: [{ index: 0, delta, finish_reason: null }] }],
      [
        null,
        {
          ...base,
          choices: [
            {
              index: 0,
              delta: {},
              finish_reason: "text" in reply ? "stop" : "tool_calls",
            },
          ],
          usage: {
            prompt_tokens: reply.tokens ?? 900,
            completion_tokens: 20,
            total_tokens: (reply.tokens ?? 900) + 20,
          },
        },
      ],
      [null, "[DONE]"],
    ]);
  },
};

const WIRES = [anthropic, responses, gemini, chat];

export class Models {
  readonly asked: { url: string; seen: Seen }[] = [];
  readonly tools = new Map<string, string>();
  url = "";
  private server = http.createServer((q, r) => void this.answer(q, r));

  static async open(): Promise<Models> {
    const m = new Models();
    await new Promise<void>((ok) => m.server.listen(0, "127.0.0.1", ok));
    m.url = `http://127.0.0.1:${(m.server.address() as { port: number }).port}`;
    return m;
  }

  private async answer(q: http.IncomingMessage, r: http.ServerResponse) {
    const chunks: Buffer[] = [];
    for await (const c of q) chunks.push(c as Buffer);
    const url = q.url ?? "";
    const wire = WIRES.find((w) => w.fits(url));
    const text = Buffer.concat(chunks).toString();
    if (!wire || q.method !== "POST" || url.includes("count_tokens")) {
      r.writeHead(200, { "content-type": "application/json" });
      r.end(JSON.stringify({ data: [], models: [], input_tokens: 10 }));
      return;
    }
    const body = JSON.parse(text);
    const s = wire.read(body);
    this.asked.push({ url, seen: s });
    for (const t of wire.tools(body)) {
      const takes = t.input_schema ?? t.parameters ?? t.parametersJsonSchema;
      const names = Object.keys(takes?.properties ?? {}).map((k) =>
        takes.required?.includes(k) ? k : `${k}?`,
      );
      const name = `${url.split("?")[0]} ${t.name ?? t.type}`;
      this.tools.set(name, names.join(", "));
    }
    r.writeHead(200, { "content-type": "text/event-stream" });
    r.end(wire.write(decide(s), this.asked.length, body));
  }

  close() {
    this.server.closeAllConnections();
    this.server.close();
  }
}
