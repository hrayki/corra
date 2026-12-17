import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import type { OmarchyTheme } from "../shared/bridge.ts";

export type RunCommand = (
  cmd: string,
  args: string[],
) => Promise<string | null>;

export type ReadOmarchyOptions = {
  home?: string;
  stateHome?: string;
  platform?: NodeJS.Platform;
  run?: RunCommand;
};

const COMMAND_TIMEOUT_MS = 2_000;

const defaultRun: RunCommand = (cmd, args) =>
  new Promise((resolve) => {
    execFile(cmd, args, { timeout: COMMAND_TIMEOUT_MS }, (error, stdout) => {
      resolve(error ? null : stdout);
    });
  });

const LEGACY_KEYS: Record<string, string> = {
  bg: "background",
  dark_bg: "dark_background",
  darker_bg: "darker_background",
  lighter_bg: "lighter_background",
  fg: "foreground",
  dark_fg: "dark_foreground",
  light_fg: "light_foreground",
  bright_fg: "bright_foreground",
};

function resolveStateHome(home: string, stateHome?: string): string {
  return (
    stateHome?.trim() ||
    process.env.XDG_STATE_HOME?.trim() ||
    path.join(home, ".local", "state")
  );
}

function readText(file: string): string | null {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
}

function parseKey(raw: string): string {
  if (
    raw.length >= 2 &&
    ((raw.startsWith('"') && raw.endsWith('"')) ||
      (raw.startsWith("'") && raw.endsWith("'")))
  ) {
    return raw.slice(1, -1);
  }
  return raw;
}

function parseValue(raw: string): string | null {
  const value = raw.trim();
  if (!value) return null;
  if (value.startsWith('"')) {
    let out = "";
    for (let i = 1; i < value.length; i++) {
      const ch = value[i];
      if (ch === "\\" && i + 1 < value.length) {
        i++;
        out += value[i];
        continue;
      }
      if (ch === '"') return out;
      out += ch;
    }
    return null;
  }
  if (value.startsWith("'")) {
    const end = value.indexOf("'", 1);
    return end < 0 ? null : value.slice(1, end);
  }
  const hash = value.indexOf("#");
  return (hash >= 0 ? value.slice(0, hash) : value).trim() || null;
}

function parseColorsToml(text: string): Map<string, string> {
  const values = new Map<string, string>();
  for (const rawLine of text.replace(/^\uFEFF/, "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const eq = line.indexOf("=");
    if (eq <= 0) continue;
    const key = parseKey(line.slice(0, eq).trim());
    if (!key) continue;
    const value = parseValue(line.slice(eq + 1));
    if (value === null) continue;
    values.set(key, value);
  }
  return values;
}

function normalizeHex(raw: string): string | null {
  const value = raw.trim().toLowerCase();
  if (!/^#[0-9a-f]+$/.test(value)) return null;
  const digits = value.slice(1);
  if (digits.length === 3) {
    return `#${digits
      .split("")
      .map((c) => c + c)
      .join("")}`;
  }
  if (digits.length === 6 || digits.length === 8) {
    return `#${digits.slice(0, 6)}`;
  }
  return null;
}

function extractColors(values: Map<string, string>): Record<string, string> {
  const colors: Record<string, string> = {};
  for (const [key, value] of values) {
    if (key === "mode" || key === "theme_type") continue;
    if (Object.hasOwn(LEGACY_KEYS, key)) continue;
    const hex = normalizeHex(value);
    if (hex) colors[key] = hex;
  }
  for (const [key, value] of values) {
    const canonical = Object.hasOwn(LEGACY_KEYS, key)
      ? LEGACY_KEYS[key]
      : undefined;
    if (!canonical || values.has(canonical)) continue;
    const hex = normalizeHex(value);
    if (hex) colors[canonical] = hex;
  }
  return colors;
}

function readMode(
  values: Map<string, string>,
  colors: Record<string, string>,
  themeDir: string,
): "light" | "dark" {
  for (const key of ["mode", "theme_type"]) {
    const value = values.get(key)?.trim().toLowerCase();
    if (value === "light" || value === "dark") return value;
  }
  if (fs.existsSync(path.join(themeDir, "light.mode"))) return "light";
  const background = colors.background;
  if (background) {
    const r = Number.parseInt(background.slice(1, 3), 16);
    const g = Number.parseInt(background.slice(3, 5), 16);
    const b = Number.parseInt(background.slice(5, 7), 16);
    if (r + g + b > 382) return "light";
  }
  return "dark";
}

function parseFont(output: string | null): string | undefined {
  if (!output) return undefined;
  const family = output.split(",")[0]?.trim();
  return family || undefined;
}

function parseRounding(output: string | null): number | undefined {
  if (!output) return undefined;
  try {
    const value = JSON.parse(output) as { int?: unknown };
    if (
      typeof value?.int === "number" &&
      Number.isFinite(value.int) &&
      value.int >= 0
    ) {
      return value.int;
    }
  } catch {
    return undefined;
  }
  return undefined;
}

export async function readOmarchyTheme(
  opts: ReadOmarchyOptions = {},
): Promise<OmarchyTheme | null> {
  const platform = opts.platform ?? process.platform;
  if (platform !== "linux") return null;
  const home = opts.home ?? os.homedir();
  const stateHome = resolveStateHome(home, opts.stateHome);
  const currents = [
    path.join(stateHome, "omarchy", "current"),
    path.join(home, ".config", "omarchy", "current"),
  ];
  let current: string | null = null;
  let themeDir = "";
  let raw = "";
  for (const candidate of currents) {
    const dir = path.join(candidate, "theme");
    if (!fs.existsSync(path.join(dir, "colors.toml"))) continue;
    current = candidate;
    themeDir = dir;
    raw = readText(path.join(dir, "colors.toml")) ?? "";
    break;
  }
  if (!current) return null;
  const values = parseColorsToml(raw);
  const colors = extractColors(values);
  const mode = readMode(values, colors, themeDir);
  const name = readText(path.join(current, "theme.name"))?.trim() || "Omarchy";
  const run = opts.run ?? defaultRun;
  const [fontOut, roundingOut] = await Promise.all([
    run("fc-match", ["monospace", "-f", "%{family}"]).catch(() => null),
    run("hyprctl", ["getoption", "decoration:rounding", "-j"]).catch(
      () => null,
    ),
  ]);
  const font = parseFont(fontOut);
  const rounding = parseRounding(roundingOut);
  const theme: OmarchyTheme = { name, mode, colors };
  if (font) theme.font = font;
  if (rounding !== undefined) theme.rounding = rounding;
  return theme;
}

export function omarchyFolders(
  home: string = os.homedir(),
  stateHome?: string,
): string[] {
  const state = resolveStateHome(home, stateHome);
  return [
    path.join(state, "omarchy", "current"),
    path.join(home, ".config", "omarchy", "current"),
    path.join(home, ".config", "fontconfig"),
    path.join(home, ".config", "hypr"),
  ];
}

export type OmarchyWatcherOptions = {
  folders: string[];
  delayMs: number;
  onTheme: (theme: OmarchyTheme | null) => void;
  read?: () => Promise<OmarchyTheme | null>;
};

function closeWatcher(watcher: fs.FSWatcher): void {
  try {
    watcher.close();
  } catch (e) {
    console.warn("couldn't close the omarchy watcher", e);
  }
}

export class OmarchyWatcher {
  private readonly folders: string[];
  private readonly delayMs: number;
  private readonly onTheme: (theme: OmarchyTheme | null) => void;
  private readonly read: () => Promise<OmarchyTheme | null>;
  private watchers = new Set<fs.FSWatcher>();
  private timer: NodeJS.Timeout | null = null;
  private last: OmarchyTheme | null | undefined = undefined;
  private chain: Promise<unknown> = Promise.resolve();
  private started = false;
  private stopped = false;

  constructor(options: OmarchyWatcherOptions) {
    this.folders = options.folders;
    this.delayMs = options.delayMs;
    this.onTheme = options.onTheme;
    this.read = options.read ?? (() => readOmarchyTheme());
  }

  async start(): Promise<OmarchyTheme | null> {
    if (!this.started) {
      this.started = true;
      this.stopped = false;
      for (const folder of this.folders) this.watch(folder);
    }
    return this.current();
  }

  latest(): OmarchyTheme | null {
    return this.last ?? null;
  }

  current(): Promise<OmarchyTheme | null> {
    if (this.last !== undefined) return Promise.resolve(this.last);
    return this.readTheme(false);
  }

  refresh(): Promise<OmarchyTheme | null> {
    return this.readTheme(true);
  }

  stop(): void {
    this.stopped = true;
    this.started = false;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    for (const watcher of this.watchers) closeWatcher(watcher);
    this.watchers.clear();
  }

  private readTheme(notify: boolean): Promise<OmarchyTheme | null> {
    const task = this.chain.then(async () => {
      let theme: OmarchyTheme | null;
      try {
        theme = await this.read();
      } catch {
        theme = null;
      }
      const previous = this.last;
      this.last = theme;
      if (
        notify &&
        !this.stopped &&
        previous !== undefined &&
        !isDeepStrictEqual(previous, theme)
      ) {
        this.onTheme(theme);
      }
      return theme;
    });
    this.chain = task.catch(() => {});
    return task;
  }

  private schedule(): void {
    if (this.stopped) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.readTheme(true);
    }, this.delayMs);
  }

  private watch(folder: string): void {
    if (this.stopped || !fs.existsSync(folder)) return;
    try {
      const watcher = fs.watch(folder, () => this.schedule());
      watcher.on("error", (e) => {
        this.watchers.delete(watcher);
        closeWatcher(watcher);
        console.warn(`omarchy watcher for ${folder} failed`, e);
      });
      watcher.on("close", () => {
        this.watchers.delete(watcher);
      });
      this.watchers.add(watcher);
    } catch (e) {
      console.warn(`couldn't watch ${folder} for Omarchy changes`, e);
    }
  }
}
