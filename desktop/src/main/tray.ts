import { execFile } from "node:child_process";
import fs from "node:fs";
import { promisify } from "node:util";
import {
  Menu,
  Tray,
  nativeImage,
  type MenuItemConstructorOptions,
} from "electron";
import type { HubProfile, TrayStats } from "../shared/bridge.ts";

const HOST = "org.kde.StatusNotifierWatcher";

async function hostedOnWayland(): Promise<boolean> {
  try {
    const { stdout } = await promisify(execFile)(
      "busctl",
      [
        "--user",
        "get-property",
        HOST,
        "/StatusNotifierWatcher",
        HOST,
        "IsStatusNotifierHostRegistered",
      ],
      { timeout: 1_000 },
    );
    return stdout.trim() === "b true";
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return true;
    return false;
  }
}

export type TrayCallbacks = {
  onShow: () => void;
  onNewThread: () => void;
  onOpenThread: (id: string) => void;
  onSwitchHub: (id: string) => void;
  onRestartRunner: () => void;
  onCheckUpdates: () => void;
  onQuit: () => void;
};

export function traySummaryLabel(stats: TrayStats): string {
  const parts: string[] = [];
  if (stats.working > 0) parts.push(`${stats.working} working`);
  if (stats.waiting > 0)
    parts.push(`${stats.waiting} need${stats.waiting === 1 ? "s" : ""} you`);
  const state = stats.hubConnected
    ? "Hub connected"
    : stats.localConnected
      ? "Hub offline · local computer active"
      : "Disconnected";
  return parts.length ? `${state} · ${parts.join(", ")}` : state;
}

export function buildTrayTemplate(
  stats: TrayStats,
  hubs: HubProfile[],
  activeHubId: string | null,
  cb: TrayCallbacks,
): MenuItemConstructorOptions[] {
  const items: MenuItemConstructorOptions[] = [
    { label: traySummaryLabel(stats), enabled: false },
    { type: "separator" },
    { label: "Show Corra", click: cb.onShow },
    { label: "New thread", click: cb.onNewThread },
  ];

  if (stats.waitingThreads.length > 0) {
    items.push({ type: "separator" });
    items.push({ label: "Needs you", enabled: false });
    for (const t of stats.waitingThreads.slice(0, 5)) {
      items.push({
        label: t.title.length > 48 ? `${t.title.slice(0, 47)}…` : t.title,
        click: () => cb.onOpenThread(t.id),
      });
    }
  }

  if (hubs.length > 1) {
    items.push({ type: "separator" });
    items.push({
      label: "Switch hub",
      submenu: hubs.map((h) => ({
        label: h.name,
        type: "radio" as const,
        checked: h.id === activeHubId,
        click: () => cb.onSwitchHub(h.id),
      })),
    });
  }

  items.push(
    { type: "separator" },
    {
      label: stats.localConnected
        ? "Local runner: running"
        : "Local runner: offline",
      enabled: false,
    },
    { label: "Restart local runner", click: cb.onRestartRunner },
    { label: "Check for updates", click: cb.onCheckUpdates },
    { type: "separator" },
    {
      label: stats.localConnected
        ? "Quit Desktop (runner stays on)"
        : "Quit Corra",
      click: cb.onQuit,
    },
  );
  return items;
}

export class DesktopTray {
  private tray: Tray | null = null;
  private stats: TrayStats = {
    hubConnected: false,
    localConnected: false,
    working: 0,
    waiting: 0,
    waitingThreads: [],
  };
  private hubs: HubProfile[] = [];
  private activeHubId: string | null = null;
  private readonly cb: TrayCallbacks;

  constructor(cb: TrayCallbacks) {
    this.cb = cb;
  }

  init(iconPath?: string): void {
    let icon = nativeImage.createEmpty();
    if (iconPath && fs.existsSync(iconPath)) {
      const loaded = nativeImage.createFromPath(iconPath);
      if (!loaded.isEmpty()) {
        icon = loaded.resize({ width: 22, height: 22 });
      }
    }
    try {
      this.tray = new Tray(icon);
      this.tray.setToolTip("Corra");
      this.tray.on("click", () => this.cb.onShow());
      this.refresh();
    } catch (e) {
      console.warn("couldn't make a tray icon", e);
      this.tray = null;
    }
  }

  updateStats(stats: TrayStats): void {
    this.stats = stats;
    this.refresh();
  }

  updateHubs(hubs: HubProfile[], activeHubId: string | null): void {
    this.hubs = hubs;
    this.activeHubId = activeHubId;
    this.refresh();
  }

  async hosted(): Promise<boolean> {
    if (!this.tray || this.tray.isDestroyed()) return false;
    return process.env.WAYLAND_DISPLAY ? hostedOnWayland() : true;
  }

  destroy(): void {
    this.tray?.destroy();
    this.tray = null;
  }

  private refresh(): void {
    if (!this.tray) return;
    this.tray.setToolTip(`Corra — ${traySummaryLabel(this.stats)}`);
    this.tray.setContextMenu(
      Menu.buildFromTemplate(
        buildTrayTemplate(this.stats, this.hubs, this.activeHubId, this.cb),
      ),
    );
  }
}
