import fs from "node:fs";
import path from "node:path";
import {
  BrowserWindow,
  app,
  nativeTheme,
  protocol,
  session,
  type DownloadItem,
  shell,
  type WebContents,
} from "electron";
import type { Events, OmarchyTheme } from "../shared/bridge.ts";
import type { ConfigStore } from "./config.ts";
import { hubPartition } from "./config.ts";
import {
  CORRA_APP_SCHEME,
  handleCorraAppRequest,
  isAllowedExternalUrl,
  resolveStartTarget,
  type LocalDirs,
  previousWebDir,
} from "./protocol.ts";
import { send } from "./ipc.ts";
import { checkSpellingOffline } from "./spelling.ts";
import { zoomAfter, zoomFactor } from "./zoom.ts";

export function registerCorraAppScheme(): void {
  protocol.registerSchemesAsPrivileged([
    {
      scheme: CORRA_APP_SCHEME,
      privileges: {
        standard: true,
        secure: true,
        supportFetchAPI: true,
        corsEnabled: true,
      },
    },
  ]);
}

export type WindowManagerOptions = {
  currentTheme?: () => OmarchyTheme | null;
  onFocus?: () => void;
  onWindowGone?: (webContentsId: number) => void;
  onDownload?: (item: DownloadItem) => void;
};

export class WindowManager {
  private mainWindow: BrowserWindow | null = null;
  private popouts = new Map<string, BrowserWindow>();
  private shown = new Map<number, string | null>();
  private quitting = false;
  private readonly config: ConfigStore;
  private readonly preloadPath: string;
  private readonly canHide: () => boolean;
  private readonly localDirs: () => LocalDirs | null;
  private readonly currentTheme: () => OmarchyTheme | null;
  private readonly onFocus: () => void;
  private readonly onWindowGone: (webContentsId: number) => void;
  private readonly onDownload: (item: DownloadItem) => void;
  private readonly registeredPartitions = new Set<string>();

  constructor(
    config: ConfigStore,
    preloadPath: string,
    canHide: () => boolean,
    localDirs: () => LocalDirs | null,
    options: WindowManagerOptions = {},
  ) {
    this.config = config;
    this.preloadPath = preloadPath;
    this.canHide = canHide;
    this.localDirs = localDirs;
    this.currentTheme = options.currentTheme ?? (() => null);
    this.onFocus = options.onFocus ?? (() => {});
    this.onWindowGone = options.onWindowGone ?? (() => {});
    this.onDownload = options.onDownload ?? (() => {});
  }

  markQuitting(): void {
    this.quitting = true;
  }

  setShownThread(sender: WebContents, id: string | null): void {
    this.shown.set(sender.id, id);
  }

  threadOnScreen(): string | null {
    const focused = BrowserWindow.getFocusedWindow();
    return focused ? (this.shown.get(focused.webContents.id) ?? null) : null;
  }

  private track(win: BrowserWindow): void {
    const id = win.webContents.id;
    win.on("closed", () => {
      this.shown.delete(id);
      this.onWindowGone(id);
    });
    win.webContents.on("did-start-navigation", (details) => {
      if (details.isMainFrame && !details.isSameDocument) this.onWindowGone(id);
    });
    win.on("focus", () => this.onFocus());
  }

  private packagedWebDir(): string {
    const appPath = app.getAppPath();
    const candidates = [
      path.join(appPath, "web"),
      previousWebDir(path.join(appPath, "web")),
      path.join(process.resourcesPath, "web"),
      path.resolve(appPath, "..", "web", "dist"),
      path.join(path.dirname(appPath), "web"),
    ];
    for (const dir of candidates) {
      if (fs.existsSync(path.join(dir, "index.html"))) return dir;
    }
    return candidates[0];
  }

  appIconPath(): string | undefined {
    const dir = this.packagedWebDir();
    for (const name of ["icon-512.png", "icon.png"]) {
      const candidate = path.join(dir, name);
      if (fs.existsSync(candidate)) return candidate;
    }
    return undefined;
  }

  private windowBackground(): string {
    const background = this.currentTheme()?.colors.background;
    if (background) return background;
    return nativeTheme.shouldUseDarkColors ? "#121211" : "#fcfcfb";
  }

  private partition(): string {
    const active = this.config.activeHub();
    return active ? hubPartition(active.id) : "persist:hub-default";
  }

  private ensureProtocolForPartition(partition: string): void {
    if (this.registeredPartitions.has(partition)) return;
    this.registeredPartitions.add(partition);
    const ses = session.fromPartition(partition);
    checkSpellingOffline(ses, app.getPath("userData"));
    ses.on("will-download", (_e, item) => this.onDownload(item));
    ses.protocol.handle(CORRA_APP_SCHEME, (req) =>
      handleCorraAppRequest(req, {
        webDir: () => this.packagedWebDir(),
        activeHubUrl: () => this.config.activeHub()?.url ?? null,
        localDirs: this.localDirs,
        themesDir: () => this.config.themesDir(),
      }),
    );
  }

  private configureSecurity(win: BrowserWindow): void {
    win.webContents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
    win.webContents.setWindowOpenHandler(({ url }) => {
      if (isAllowedExternalUrl(url)) {
        void shell.openExternal(url);
      }
      return { action: "deny" };
    });
  }

  private windows(): BrowserWindow[] {
    return [this.mainWindow, ...this.popouts.values()].filter(
      (w): w is BrowserWindow => !!w && !w.isDestroyed(),
    );
  }

  private setZoom(level: number): void {
    if (level === this.config.get().zoomLevel) return;
    this.config.update({ zoomLevel: level });
    for (const w of this.windows()) w.webContents.setZoomLevel(level);
  }

  private configureZoom(win: BrowserWindow): void {
    win.webContents.on("before-input-event", (event, input) => {
      const next = zoomAfter(input, this.config.get().zoomLevel);
      if (next === null) return;
      event.preventDefault();
      this.setZoom(next);
    });
    win.webContents.on("did-finish-load", () => {
      win.webContents.setZoomLevel(this.config.get().zoomLevel);
    });
  }

  private loadTarget(
    win: BrowserWindow,
    hash?: string,
    popout?: boolean,
  ): void {
    const target = resolveStartTarget({
      devUrl: process.env.CORRA_DESKTOP_URL,
      hash,
      popout,
    });
    void win.loadURL(target);
  }

  createMain(hash?: string): BrowserWindow {
    if (this.mainWindow && !this.mainWindow.isDestroyed()) {
      return this.mainWindow;
    }
    const partition = this.partition();
    this.ensureProtocolForPartition(partition);
    const saved = this.config.get().windowBounds;
    const win = new BrowserWindow({
      width: saved?.width ?? 1280,
      height: saved?.height ?? 840,
      x: saved?.x,
      y: saved?.y,
      minWidth: 760,
      minHeight: 540,
      title: "Corra",
      icon: this.appIconPath(),
      backgroundColor: this.windowBackground(),
      autoHideMenuBar: true,
      show: false,
      webPreferences: {
        preload: this.preloadPath,
        partition,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webSecurity: true,
        zoomFactor: zoomFactor(this.config.get().zoomLevel),
      },
    });
    win.removeMenu();
    this.configureSecurity(win);
    this.configureZoom(win);
    this.track(win);
    win.once("ready-to-show", () => win.show());
    win.on("close", (e) => {
      if (!this.quitting && this.canHide()) {
        e.preventDefault();
        win.hide();
        return;
      }
      const b = win.getBounds();
      this.config.update({
        windowBounds: { x: b.x, y: b.y, width: b.width, height: b.height },
      });
    });
    win.on("closed", () => {
      if (this.mainWindow === win) this.mainWindow = null;
    });
    this.mainWindow = win;
    this.loadTarget(win, hash);
    return win;
  }

  showOrFocus(hash?: string): BrowserWindow {
    const win = this.createMain(hash);
    if (win.isMinimized()) win.restore();
    win.show();
    win.focus();
    return win;
  }

  toggle(): void {
    if (
      this.mainWindow &&
      !this.mainWindow.isDestroyed() &&
      this.mainWindow.isVisible() &&
      this.mainWindow.isFocused()
    ) {
      this.mainWindow.hide();
      return;
    }
    this.showOrFocus();
  }

  navigate(hash: string): void {
    const opening = !this.mainWindow || this.mainWindow.isDestroyed();
    const win = this.showOrFocus(hash);
    if (opening) return;
    if (win.webContents.isLoading()) {
      win.webContents.once("did-finish-load", () =>
        send(win.webContents, "corra:navigate", hash),
      );
      return;
    }
    send(win.webContents, "corra:navigate", hash);
  }

  reloadForActiveHub(): void {
    for (const win of this.popouts.values()) {
      if (!win.isDestroyed()) win.close();
    }
    this.popouts.clear();
    const old =
      this.mainWindow && !this.mainWindow.isDestroyed()
        ? this.mainWindow
        : null;
    if (old) {
      const bounds = old.getBounds();
      this.config.update({ windowBounds: bounds });
      this.mainWindow = null;
    }
    this.showOrFocus();
    if (old && !old.isDestroyed()) {
      old.destroy();
    }
  }

  openThreadPopout(threadId: string): BrowserWindow {
    const existing = this.popouts.get(threadId);
    if (existing && !existing.isDestroyed()) {
      if (existing.isMinimized()) existing.restore();
      existing.show();
      existing.focus();
      return existing;
    }
    const partition = this.partition();
    this.ensureProtocolForPartition(partition);
    const win = new BrowserWindow({
      width: 960,
      height: 760,
      minWidth: 540,
      minHeight: 440,
      title: "Corra",
      icon: this.appIconPath(),
      backgroundColor: this.windowBackground(),
      autoHideMenuBar: true,
      webPreferences: {
        preload: this.preloadPath,
        partition,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webSecurity: true,
        zoomFactor: zoomFactor(this.config.get().zoomLevel),
      },
    });
    win.removeMenu();
    this.configureSecurity(win);
    this.configureZoom(win);
    this.track(win);
    win.on("closed", () => {
      if (this.popouts.get(threadId) === win) this.popouts.delete(threadId);
    });
    this.popouts.set(threadId, win);
    this.loadTarget(win, `#/t/${encodeURIComponent(threadId)}`, true);
    return win;
  }

  broadcast<E extends keyof Events>(channel: E, payload: Events[E]): void {
    for (const win of this.windows()) send(win.webContents, channel, payload);
  }
}
