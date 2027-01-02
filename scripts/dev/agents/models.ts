import http from "node:http";

type Json = any;

export type Call =
  | { do: "run"; command: string; left: boolean; asks: boolean }
  | { do: "write"; path: string; text: string }
  | { do: "look"; path: string }
  | { do: "edit"; path: string; from: string; to: string }
  | { do: "mcp"; server: string; tool: string; args: Json }
  | { do: "find"; server: string; tool: string }
  | { do: "resource"; server: string; uri: string }
  | { do: "wait"; seconds: number }
  | { do: "agent"; name: string; prompt: string }
  | { do: "wonder"; question: string; options: string[] };

export type Reply = ({ calls: Call[] } | { text: string }) & {
  tokens?: number;
  thought?: string;
  refused?: string;
  goResets?: string;
};

export type Seen = { users: string[]; calls: number; whole: string };

type Wire = {
  fits: (url: string) => boolean;
  read: (body: Json) => Seen;
  tools: (body: Json) => Json[];
  write: (reply: Reply, n: number, body: Json) => string;
};

type Step = Call | { do: "both"; calls: Call[] };

const steps = (text: string) =>
  [...text.matchAll(/(?:^|content=)do: (.+)$/gm)].map((m) => m[1].trim());

export const program = (...lines: string[]) =>
  lines.map((l) => `do: ${l}`).join("\n");

function step(said: string): Step | null {
  if (!said.startsWith("both ")) return call(said);
  const calls = said.slice(5).split(" || ").map(call);
  return { do: "both", calls: calls.filter((c) => c !== null) };
}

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
    case "edit":
      return { do: "edit", path: rest[0], from: rest[1], to: rest[2] };
    case "mcp":
      return {
        do: "mcp",
        server: rest[0],
        tool: rest[1],
        args: JSON.parse(rest.slice(2).join(" ") || "{}"),
      };
    case "find":
      return { do: "find", server: rest[0], tool: rest[1] };
    case "resource":
      return { do: "resource", server: rest[0], uri: rest[1] };
    case "wait":
      return { do: "wait", seconds: Number(after) };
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

const SUMMARY_ASKED = "You MUST use this format for your response";
const SUMMARY = `## Objective
- Try the agent

## Requirements
- (none)

## Decisions
- (none)

## Work State
### Completed
- (none)

### Active
- (none)

### Blocked
- (none)

## Next Move
1. (none)

## Relevant Files
(none)

## Important Context
- (none)`;

export function decide(seen: Seen): Reply {
  if (seen.users.at(-1)?.startsWith("Write a short title"))
    return { text: "Scripted thread" };
  if (seen.users.at(-1)?.includes(SUMMARY_ASKED)) return { text: SUMMARY };
  const plan = steps(seen.users.findLast((u) => steps(u).length) ?? "");
  const calls = plan.map(step);
  const next = calls.filter((c) => c !== null)[seen.calls];
  if (next) return { calls: next.do === "both" ? next.calls : [next] };
  const last = plan.at(-1) ?? "";
  if (last.startsWith("say ")) return { text: last.slice(4) };
  if (last.startsWith("refuse ")) return { text: "", refused: last.slice(7) };
  if (last.startsWith("go limit "))
    return { text: "", goResets: last.slice(9) };
  if (last.startsWith("think ")) {
    const [thought, text] = last.slice(6).split(" ~ ");
    return { text, thought };
  }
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
        calls: Number(
          Array.isArray(m.content) &&
            m.content.some((c: Json) => c.type === "tool_use"),
        ),
      })),
      b,
    ),
  write: (reply, n, b) => {
    const blocks: Json[] =
      "text" in reply
        ? [{ type: "text", text: reply.text }]
        : reply.calls.map((c, at) => {
            const id = at ? `toolu_${n}_${at}` : `toolu_${n}`;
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
            if (c.do === "edit")
              return tool("Edit", {
                file_path: c.path,
                old_string: c.from,
                new_string: c.to,
              });
            if (c.do === "mcp")
              return tool(`mcp__${c.server}__${c.tool}`, c.args);
            if (c.do === "resource")
              return tool("ReadMcpResourceTool", {
                server: c.server,
                uri: c.uri,
              });
            if (c.do === "find")
              return tool("ToolSearch", {
                query: `select:mcp__${c.server}__${c.tool}`,
              });
            if (c.do === "wait")
              return tool("ScheduleWakeup", {
                delaySeconds: c.seconds,
                reason: "Looks again",
                prompt: "say Woke up.",
                noop: false,
              });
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
          });
    const usage = { input_tokens: reply.tokens ?? 900, output_tokens: 20 };
    const shown = (block: Json, index: number): Json[] => {
      const text = block.type === "text";
      const delta = text
        ? { type: "text_delta", text: block.text }
        : {
            type: "input_json_delta",
            partial_json: JSON.stringify(block.input),
          };
      const content_block = text
        ? { type: "text", text: "" }
        : { ...block, input: {} };
      return [
        { type: "content_block_start", index, content_block },
        { type: "content_block_delta", index, delta },
        { type: "content_block_stop", index },
      ];
    };
    const thinks = (delta: Json) => ({
      type: "content_block_delta",
      index: 0,
      delta,
    });
    const thought = reply.thought
      ? [
          {
            type: "content_block_start",
            index: 0,
            content_block: { type: "thinking", thinking: "", signature: "" },
          },
          thinks({ type: "thinking_delta", thinking: reply.thought }),
          thinks({ type: "signature_delta", signature: "c2ln" }),
          { type: "content_block_stop", index: 0 },
        ]
      : [];
    const at = thought.length ? 1 : 0;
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
      ...thought,
      ...blocks.flatMap((block, i) => shown(block, at + i)),
      {
        type: "message_delta",
        delta: {
          stop_reason: "text" in reply ? "end_turn" : "tool_use",
          stop_sequence: null,
        },
        usage,
      },
      { type: "message_stop" },
    ];
    return sse(events.map((e) => [e.type, e]));
  },
};

const change = (path: string, from: string, to: string) =>
  `*** Begin Patch\n*** Update File: ${path}\n@@\n-${from}\n+${to}\n*** End Patch\n`;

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
      const mcp = (c: Extract<Call, { do: "mcp" }>) =>
        `tools.${`mcp__${c.server}__${c.tool}`.replaceAll("-", "_")}(${given(c.args)})`;
      if (reply.calls.length > 1) {
        const all = reply.calls.filter((c) => c.do === "mcp").map(mcp);
        return script(`text(await Promise.allSettled([${all.join(", ")}]))`);
      }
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
      if (c.do === "edit")
        return script(
          `text(await tools.apply_patch(${given(change(c.path, c.from, c.to))}))`,
        );
      if (c.do === "mcp") return script(`const r = await ${mcp(c)}; text(r)`);
      if (c.do === "resource") {
        const args = { server: c.server, uri: c.uri };
        return script(`text(await tools.read_mcp_resource(${given(args)}))`);
      }
      if (c.do === "find")
        return script(
          `text(ALL_TOOLS.filter((t) => t.name.includes(${given(c.tool)})))`,
        );
      if (c.do === "wait")
        return {
          type: "function_call",
          id: `fc_${n}`,
          call_id: `call_${n}`,
          namespace: "clock",
          name: "sleep",
          arguments: given({ duration_ms: c.seconds * 1000 }),
        };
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
    const thinks = (type: string, more: Json): [string, Json] => [
      type,
      { type, item_id: `rs_${n}`, output_index: 0, summary_index: 0, ...more },
    ];
    const said = { type: "summary_text", text: reply.thought };
    const thinking = { type: "reasoning", id: `rs_${n}` };
    const thought = reply.thought
      ? [
          thinks("response.output_item.added", {
            item: { ...thinking, summary: [] },
          }),
          thinks("response.reasoning_summary_text.delta", {
            delta: reply.thought,
          }),
          thinks("response.output_item.done", {
            item: { ...thinking, summary: [said], encrypted_content: "x" },
          }),
        ]
      : [];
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
      ...thought,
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

const listedAs = (body: Json, server: string): string =>
  new RegExp(`- (${server}[\\w-]*)[ .:]`).exec(JSON.stringify(body))?.[1] ??
  server;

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
          calls: Number((c.parts ?? []).some((p: Json) => p.functionCall)),
        };
      }),
      b,
    ),
  write: (reply, _n, b) => {
    const part = (c: Call) => {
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
      if (c.do === "edit")
        return tool("edit_file", {
          Path: c.path,
          Target: c.from,
          Replacement: c.to,
        });
      if (c.do === "find") {
        const at = /App Data Directory: (.+?)\\n/.exec(JSON.stringify(b))?.[1];
        return tool("read_file", {
          Path: `${at}/mcp/${listedAs(b, c.server)}/${c.tool}.json`,
        });
      }
      if (c.do === "mcp")
        return tool("call_mcp_tool", {
          ServerName: listedAs(b, c.server),
          ToolName: c.tool,
          Arguments: c.args,
        });
      if (c.do === "resource")
        return tool("read_resource", {
          ServerName: listedAs(b, c.server),
          Uri: c.uri,
        });
      if (c.do === "wait")
        return tool("schedule", {
          DurationSeconds: c.seconds,
          Prompt: "Looks again",
        });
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
    };
    const parts =
      "text" in reply ? [{ text: reply.text }] : reply.calls.map(part);
    return sse([
      [
        null,
        {
          candidates: [
            {
              content: {
                role: "model",
                parts: [
                  ...(reply.thought
                    ? [{ text: reply.thought, thought: true }]
                    : []),
                  ...parts,
                ],
              },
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

const opencode = (c: Call): [string, Json] => {
  if (c.do === "run")
    return [
      "shell",
      { command: c.command, ...(c.left ? { background: true } : {}) },
    ];
  if (c.do === "write") return ["write", { path: c.path, content: c.text }];
  if (c.do === "look") return ["read", { path: c.path }];
  if (c.do === "edit")
    return ["edit", { path: c.path, oldString: c.from, newString: c.to }];
  if (c.do === "mcp")
    return [
      "execute",
      {
        code: `return await tools[${JSON.stringify(c.server)}].${c.tool}(${JSON.stringify(c.args)})`,
      },
    ];
  if (c.do === "resource")
    return [
      "execute",
      {
        code: `return await tools.opencode.read_mcp_resource(${JSON.stringify({ server: c.server, uri: c.uri })})`,
      },
    ];
  if (c.do === "find")
    return [
      "execute",
      { code: `return await search(${JSON.stringify(c.tool)})` },
    ];
  if (c.do === "wait") return ["shell", { command: `sleep ${c.seconds}` }];
  if (c.do === "wonder")
    return [
      "question",
      {
        questions: [
          {
            question: c.question,
            header: "Choice",
            options: c.options.map((label) => ({ label, description: label })),
          },
        ],
      },
    ];
  return [
    "subagent",
    { agent: "general", description: c.name, prompt: c.prompt },
  ];
};

const grok = (c: Call): [string, Json] => {
  if (c.do === "run")
    return [
      "Shell",
      {
        command: c.command,
        description: "Run it",
        ...(c.left ? { block_until_ms: 0 } : {}),
      },
    ];
  if (c.do === "write") return ["Write", { path: c.path, contents: c.text }];
  if (c.do === "look") return ["Read", { path: c.path }];
  if (c.do === "edit")
    return [
      "StrReplace",
      { path: c.path, old_string: c.from, new_string: c.to },
    ];
  if (c.do === "mcp")
    return [
      "CallMcpTool",
      { server: c.server, toolName: c.tool, arguments: c.args },
    ];
  if (c.do === "resource")
    return ["FetchMcpResource", { server: c.server, uri: c.uri }];
  if (c.do === "find")
    return ["GetMcpTools", { server: c.server, toolName: c.tool }];
  if (c.do === "wait") return ["Await", { block_until_ms: c.seconds * 1000 }];
  if (c.do === "wonder")
    return [
      "AskQuestion",
      {
        questions: [
          {
            id: "choice",
            prompt: c.question,
            options: c.options.map((label) => ({ id: label, label })),
          },
        ],
      },
    ];
  return [
    "Task",
    { description: c.name, prompt: c.prompt, run_in_background: true },
  ];
};

const called = (c: Call, body: Json): [string, Json] => {
  const has = (name: string) => chat.tools(body).some((t) => t.name === name);
  return has("Shell") ? grok(c) : opencode(c);
};

const chat: Wire = {
  fits: (url) => url.startsWith("/v1/chat/completions"),
  tools: (b) => (b.tools ?? []).map((t: Json) => t.function),
  read: (b) =>
    seen(
      b.messages.map((m: Json) => ({
        user: m.role === "user" ? texts(m.content) : undefined,
        calls: Number(Boolean(m.tool_calls?.length)),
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
      const tool_calls = reply.calls.map((c, index) => {
        const [name, args] = called(c, b);
        return {
          index,
          id: index ? `call_${n}_${index}` : `call_${n}`,
          type: "function",
          function: { name, arguments: JSON.stringify(args) },
        };
      });
      return { role: "assistant", tool_calls };
    })();
    const says = (delta: Json): [null, Json] => [
      null,
      { ...base, choices: [{ index: 0, delta, finish_reason: null }] },
    ];
    return sse([
      ...(reply.thought
        ? [says({ role: "assistant", reasoning_content: reply.thought })]
        : []),
      says(delta),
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

const OFFERED = {
  object: "list",
  data: [
    {
      id: "scripted",
      model: "scripted",
      object: "model",
      context_length: 200000,
      context_window: 200000,
      api_backend: "chat_completions",
    },
  ],
};
const GROK_KEY = {
  name: "scripted",
  acls: ["api-key:model:*", "api-key:endpoint:*"],
  api_key_blocked: false,
  api_key_disabled: false,
  team_blocked: false,
};

const WIRES = [anthropic, responses, gemini, chat];

export class Models {
  readonly asked: { url: string; seen: Seen; bearer: string }[] = [];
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
    const url = (q.url ?? "").replace(/^\/plan/, "");
    const wire = WIRES.find((w) => w.fits(url));
    const text = Buffer.concat(chunks).toString();
    if (!wire || q.method !== "POST" || url.includes("count_tokens")) {
      r.writeHead(200, { "content-type": "application/json" });
      const plain = { models: [], input_tokens: 10 };
      const about = url.endsWith("/api-key") ? GROK_KEY : OFFERED;
      r.end(JSON.stringify({ ...plain, ...about }));
      return;
    }
    const body = JSON.parse(text);
    const s = wire.read(body);
    const bearer = q.headers.authorization?.replace(/^Bearer /, "") ?? "";
    this.asked.push({ url, seen: s, bearer });
    for (const t of wire.tools(body)) {
      const takes = t.input_schema ?? t.parameters ?? t.parametersJsonSchema;
      const names = Object.keys(takes?.properties ?? {}).map((k) =>
        takes.required?.includes(k) ? k : `${k}?`,
      );
      const name = `${url.split("?")[0]} ${t.name ?? t.type}`;
      this.tools.set(name, names.join(", "));
    }
    const reply = decide(s);
    if (reply.goResets) {
      r.writeHead(429, { "content-type": "application/json" });
      const error = {
        type: "GoUsageLimitError",
        message: "Go usage limit exceeded",
      };
      const metadata = {
        workspace: "wrk_scripted",
        limitName: "weekly",
        product: "go",
        resetsAt: reply.goResets,
      };
      r.end(JSON.stringify({ type: "error", error, metadata }));
      return;
    }
    if (reply.refused) {
      r.writeHead(400, { "content-type": "application/json" });
      const error = {
        type: "invalid_request_error",
        code: 400,
        status: "INVALID_ARGUMENT",
        message: reply.refused,
      };
      r.end(JSON.stringify({ type: "error", error }));
      return;
    }
    r.writeHead(200, { "content-type": "text/event-stream" });
    r.end(wire.write(reply, this.asked.length, body));
  }

  close() {
    this.server.closeAllConnections();
    this.server.close();
  }
}
