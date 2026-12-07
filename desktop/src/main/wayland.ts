import type { CliAction } from "../shared/types.ts";

export type CommandLineLike = {
  appendSwitch(name: string, value?: string): void;
  getSwitchValue(name: string): string;
};

const LIST_SWITCHES = new Set(["enable-features", "enable-blink-features"]);

export function chromiumSwitches(
  platform: NodeJS.Platform = process.platform,
): [string, string][] {
  const out: [string, string][] = [
    ["enable-blink-features", "MiddleClickAutoscroll"],
  ];
  if (platform === "linux") {
    out.push(
      ["ozone-platform-hint", "auto"],
      ["enable-features", "WaylandWindowDecorations,UseOzonePlatform"],
    );
  }
  return out;
}

export function applyChromiumFlags(
  commandLine: CommandLineLike,
  platform: NodeJS.Platform = process.platform,
): void {
  for (const [key, value] of chromiumSwitches(platform)) {
    const had = commandLine.getSwitchValue(key);
    if (!had) {
      commandLine.appendSwitch(key, value);
      continue;
    }
    if (!LIST_SWITCHES.has(key)) continue;
    const items = had.split(",").filter(Boolean);
    for (const item of value.split(",")) {
      if (!items.includes(item)) items.push(item);
    }
    commandLine.appendSwitch(key, items.join(","));
  }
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
  if (host === "pair") {
    const hub = parsed.searchParams.get("hub")?.trim() ?? "";
    const code = parsed.searchParams.get("code")?.trim() ?? "";
    if (hub && code) return { kind: "pair", hub, code };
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
  if (threadIdx >= 0 && argv[threadIdx + 1]) {
    return {
      kind: "navigate",
      hash: `#/t/${encodeURIComponent(argv[threadIdx + 1])}`,
    };
  }
  return { kind: "focus" };
}
