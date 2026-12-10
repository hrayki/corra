import type { CliAction } from "../shared/types.ts";

export type CommandLineLike = {
  appendSwitch(name: string, value?: string): void;
  getSwitchValue(name: string): string;
};

export function enableAutoscroll(commandLine: CommandLineLike): void {
  const features = commandLine
    .getSwitchValue("enable-blink-features")
    .split(",")
    .filter(Boolean);
  if (features.includes("MiddleClickAutoscroll")) return;
  commandLine.appendSwitch(
    "enable-blink-features",
    [...features, "MiddleClickAutoscroll"].join(","),
  );
}

export function launchArgv(data: unknown, argv: string[]): readonly string[] {
  const sent = (data as { argv?: unknown } | null)?.argv;
  return Array.isArray(sent) && sent.every((a) => typeof a === "string")
    ? sent
    : argv;
}

export function parseCorraUrl(raw: string): CliAction | null {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return null;
  }
  if (parsed.protocol !== "corra:") return null;
  const host = parsed.hostname.toLowerCase();
  const rest = parsed.pathname.replace(/^\/+/, "");

  if (host === "t" && rest) {
    return { kind: "navigate", hash: `#/t/${encodeURIComponent(rest)}` };
  }
  if (host === "new") {
    return {
      kind: "navigate",
      hash: rest ? `#/new/${encodeURIComponent(rest)}` : "#/new",
    };
  }
  if (host === "new-machine" && rest) {
    return {
      kind: "navigate",
      hash: `#/new-machine/${encodeURIComponent(rest)}`,
    };
  }
  if (host === "settings") {
    return { kind: "navigate", hash: "#/settings" };
  }
  return { kind: "focus" };
}

export function parseCliTrigger(argv: readonly string[]): CliAction {
  for (const arg of argv) {
    if (arg.startsWith("corra://")) {
      const fromUrl = parseCorraUrl(arg);
      if (fromUrl) return fromUrl;
    }
  }
  if (argv.includes("--toggle")) return { kind: "toggle" };
  if (argv.includes("--focus-waiting")) return { kind: "focus_waiting" };
  if (argv.includes("--new-thread")) return { kind: "navigate", hash: "#/new" };
  const threadIdx = argv.indexOf("--thread");
  const thread =
    argv.find((a) => a.startsWith("--thread="))?.slice("--thread=".length) ||
    (threadIdx >= 0 ? argv[threadIdx + 1] : undefined);
  if (thread) {
    return { kind: "navigate", hash: `#/t/${encodeURIComponent(thread)}` };
  }
  return { kind: "focus" };
}
