import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import type { HubProfile } from "../shared/bridge.ts";
import type { WindowBounds, WindowSize } from "../shared/types.ts";
import { clampZoom } from "./zoom.ts";

export type DesktopConfig = {
  hubs: HubProfile[];
  activeHubId: string | null;
  windowBounds?: WindowBounds;
  popoutSize?: WindowSize;
  zoomLevel: number;
  autoPairedHubs: string[];
};

export function defaultConfigDir(): string {
  const xdg = process.env.XDG_CONFIG_HOME?.trim();
  return path.join(xdg || path.join(os.homedir(), ".config"), "corra-desktop");
}

export function hubPartition(hubId: string): string {
  const safe = hubId.replace(/[^a-zA-Z0-9_-]/g, "");
  return `persist:hub-${safe || "default"}`;
}

export function normalizeHubUrl(raw: string): string {
  let trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) throw new Error("Hub URL cannot be empty");
  if (!/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed)) {
    const isLocal = /^(localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(\/|$)/i.test(
      trimmed,
    );
    trimmed = `${isLocal ? "http" : "https"}://${trimmed}`;
  }
  const u = new URL(trimmed);
  if (u.protocol !== "https:" && u.protocol !== "http:") {
    throw new Error("Hub URL must use http:// or https://");
  }
  return u.toString().replace(/\/+$/, "");
}

const isHub = (v: unknown): v is HubProfile =>
  !!v &&
  typeof v === "object" &&
  typeof (v as HubProfile).id === "string" &&
  typeof (v as HubProfile).name === "string" &&
  typeof (v as HubProfile).url === "string";

const isSize = (v: unknown): v is WindowSize =>
  !!v &&
  typeof v === "object" &&
  typeof (v as WindowSize).width === "number" &&
  typeof (v as WindowSize).height === "number";

function readJsonObject(file: string): Record<string, unknown> {
  let raw: string;
  try {
    raw = fs.readFileSync(file, "utf8");
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "ENOENT") setAside(file);
    return {};
  }
  const parsed = parseObject(raw);
  if (parsed) return parsed;
  setAside(file);
  return {};
}

function setAside(file: string): void {
  try {
    fs.renameSync(file, `${file}.unreadable`);
  } catch (e) {
    process.emitWarning(`couldn't move ${file} aside: ${(e as Error).message}`);
  }
}

function parseObject(raw: string): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(raw);
    return value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

function writeJsonFile(file: string, value: unknown): void {
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const next = `${file}.next`;
  fs.writeFileSync(next, JSON.stringify(value, null, 2), { mode: 0o600 });
  fs.renameSync(next, file);
}

export class ConfigStore {
  readonly filePath: string;
  private data: DesktopConfig;
  private readonly autoPairFailedHubs = new Set<string>();

  constructor(dir: string = defaultConfigDir()) {
    this.filePath = path.join(dir, "config.json");
    this.data = this.load();
  }

  themesDir(): string {
    return path.join(path.dirname(this.filePath), "themes");
  }

  private load(): DesktopConfig {
    const raw = readJsonObject(this.filePath);
    const hubs = Array.isArray(raw.hubs) ? raw.hubs.filter(isHub) : [];
    return {
      hubs: hubs.map((h) => ({ id: h.id, name: h.name, url: h.url })),
      activeHubId: typeof raw.activeHubId === "string" ? raw.activeHubId : null,
      windowBounds: isSize(raw.windowBounds) ? raw.windowBounds : undefined,
      popoutSize: isSize(raw.popoutSize) ? raw.popoutSize : undefined,
      zoomLevel: clampZoom(Number(raw.zoomLevel ?? 0)),
      autoPairedHubs: Array.isArray(raw.autoPairedHubs)
        ? raw.autoPairedHubs.filter((h): h is string => typeof h === "string")
        : [],
    };
  }

  private save(): void {
    writeJsonFile(this.filePath, this.data);
  }

  get(): DesktopConfig {
    return structuredClone(this.data);
  }

  update(patch: Partial<DesktopConfig>): DesktopConfig {
    this.data = { ...this.data, ...patch };
    this.save();
    return this.get();
  }

  listHubs(): HubProfile[] {
    return structuredClone(this.data.hubs);
  }

  activeHub(): HubProfile | null {
    if (!this.data.hubs.length) return null;
    return (
      this.data.hubs.find((h) => h.id === this.data.activeHubId) ??
      this.data.hubs[0]
    );
  }

  addHub(input: { name: string; url: string }): HubProfile {
    const url = normalizeHubUrl(input.url);
    const existing = this.data.hubs.find((h) => h.url === url);
    if (existing) {
      existing.name = input.name.trim() || existing.name;
      this.data.activeHubId = existing.id;
      this.save();
      return structuredClone(existing);
    }
    const profile: HubProfile = {
      id: crypto.randomUUID(),
      name: input.name.trim() || new URL(url).host,
      url,
    };
    this.data.hubs.push(profile);
    this.data.activeHubId = profile.id;
    this.save();
    return structuredClone(profile);
  }

  switchHub(id: string): HubProfile {
    const found = this.data.hubs.find((h) => h.id === id);
    if (!found) throw new Error("No such hub");
    this.data.activeHubId = found.id;
    this.save();
    return structuredClone(found);
  }

  claimAutoPair(hubId: string): boolean {
    if (
      !this.data.hubs.some((h) => h.id === hubId) ||
      this.autoPairFailedHubs.has(hubId) ||
      this.data.autoPairedHubs.includes(hubId)
    ) {
      return false;
    }
    this.data.autoPairedHubs.push(hubId);
    this.save();
    return true;
  }

  autoPairFailed(hubId: string): void {
    this.autoPairFailedHubs.add(hubId);
    this.data.autoPairedHubs = this.data.autoPairedHubs.filter(
      (h) => h !== hubId,
    );
    this.save();
  }

  removeHub(id: string): void {
    this.data.hubs = this.data.hubs.filter((h) => h.id !== id);
    this.data.autoPairedHubs = this.data.autoPairedHubs.filter((h) => h !== id);
    if (this.data.activeHubId === id) {
      this.data.activeHubId = this.data.hubs[0]?.id ?? null;
    }
    this.save();
  }
}
