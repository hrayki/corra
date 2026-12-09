import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import type { DesktopConfig, HubProfile } from "../shared/types.ts";
import { clampZoom } from "./zoom.ts";

export function defaultConfigDir(): string {
  const xdg = process.env.XDG_CONFIG_HOME?.trim();
  if (xdg) return path.join(xdg, "corra-desktop");
  if (process.platform === "darwin") {
    return path.join(
      os.homedir(),
      "Library",
      "Application Support",
      "corra-desktop",
    );
  }
  return path.join(os.homedir(), ".config", "corra-desktop");
}

export function defaultConfig(): DesktopConfig {
  return {
    hubs: [],
    activeHubId: null,
    closeToTray: true,
    notifications: true,
    autoLaunch: false,
    zoomLevel: 0,
  };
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

  constructor(dir: string = defaultConfigDir()) {
    this.filePath = path.join(dir, "config.json");
    this.data = this.load();
  }

  private load(): DesktopConfig {
    const parsed = readJsonObject(this.filePath) as Partial<DesktopConfig>;
    return {
      ...defaultConfig(),
      ...parsed,
      hubs: Array.isArray(parsed.hubs) ? parsed.hubs : [],
      zoomLevel: clampZoom(Number(parsed.zoomLevel ?? 0)),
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

  addHub(input: {
    name: string;
    url: string;
    machineId?: string;
    localSocket?: string;
    runnerTokenFile?: string;
  }): HubProfile {
    const url = normalizeHubUrl(input.url);
    const existing = this.data.hubs.find((h) => h.url === url);
    if (existing) {
      existing.name = input.name.trim() || existing.name;
      if (input.machineId) existing.machineId = input.machineId;
      if (input.localSocket) existing.localSocket = input.localSocket;
      if (input.runnerTokenFile)
        existing.runnerTokenFile = input.runnerTokenFile;
      this.data.activeHubId = existing.id;
      this.save();
      return structuredClone(existing);
    }
    const profile: HubProfile = {
      id: crypto.randomUUID(),
      name: input.name.trim() || new URL(url).host,
      url,
      machineId: input.machineId,
      localSocket: input.localSocket,
      runnerTokenFile: input.runnerTokenFile,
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

  removeHub(id: string): void {
    this.data.hubs = this.data.hubs.filter((h) => h.id !== id);
    if (this.data.activeHubId === id) {
      this.data.activeHubId = this.data.hubs[0]?.id ?? null;
    }
    this.save();
  }
}

export type SafeStorageLike = {
  isEncryptionAvailable(): boolean;
  encryptString(plain: string): Buffer;
  decryptString(encrypted: Buffer): string;
};

type StoredSecret = {
  encrypted: boolean;
  value: string;
};

export class SecretBox {
  readonly filePath: string;
  private readonly backend: SafeStorageLike | null;

  constructor(
    dir: string = defaultConfigDir(),
    backend: SafeStorageLike | null = null,
  ) {
    this.filePath = path.join(dir, "secrets.json");
    this.backend = backend;
  }

  private readAll(): Record<string, StoredSecret> {
    return readJsonObject(this.filePath) as Record<string, StoredSecret>;
  }

  private writeAll(map: Record<string, StoredSecret>): void {
    writeJsonFile(this.filePath, map);
  }

  usingKeyring(): boolean {
    return !!this.backend?.isEncryptionAvailable();
  }

  set(key: string, plaintext: string): { encrypted: boolean } {
    const all = this.readAll();
    if (this.backend?.isEncryptionAvailable()) {
      const buf = this.backend.encryptString(plaintext);
      all[key] = { encrypted: true, value: buf.toString("base64") };
      this.writeAll(all);
      return { encrypted: true };
    }
    all[key] = { encrypted: false, value: plaintext };
    this.writeAll(all);
    return { encrypted: false };
  }

  get(key: string): string | null {
    const entry = this.readAll()[key];
    if (!entry) return null;
    if (!entry.encrypted) return entry.value;
    if (!this.backend?.isEncryptionAvailable()) return null;
    try {
      return this.backend.decryptString(Buffer.from(entry.value, "base64"));
    } catch {
      return null;
    }
  }

  delete(key: string): void {
    const all = this.readAll();
    if (key in all) {
      delete all[key];
      this.writeAll(all);
    }
  }
}
