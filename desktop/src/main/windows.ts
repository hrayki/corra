import fs from "node:fs";
import path from "node:path";
import {
  BrowserWindow,
  app,
  dialog,
  nativeTheme,
  protocol,
  session,
  type ContextMenuParams,
  type DownloadItem,
  shell,
  type Session,
  type WebContents,
} from "electron";
import type {
  Edit,
  Events,
  OmarchyTheme,
  WindowKey,
} from "../shared/bridge.ts";
import type { ConfigStore } from "./config.ts";
import { hubPartition } from "./config.ts";
import {
  CORRA_APP_SCHEME,
  handleCorraAppRequest,
  isAllowedExternalUrl,
  isAppPage,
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

const CRASHED_AGAIN_MS = 60_000;
const POPOUT = { width: 960, height: 760 };
const ALLOWED = new Set([
  "media",
  "clipboard-sanitized-write",
  "screen-wake-lock",
]);

export const ourPage = (url: string): boolean =>
  isAppPage(url, process.env.CORRA_DESKTOP_URL);

function openOutside(url: string): void {
  if (isAllowedExternalUrl(url)) void shell.openExternal(url);
}

function limitPermissions(ses: Session): void {
  ses.setPermissionCheckHandler((_wc, permission, _origin, details) => {
    if (!details.isMainFrame || !ALLOWED.has(permission)) return false;
    return permission !== "media" || details.mediaType !== "video";
  });
  ses.setPermissionRequestHandler((_wc, permission, answer, details) => {
    const video =
      "mediaTypes" in details && details.mediaTypes?.includes("video");
    answer(details.isMainFrame && ALLOWED.has(permission) && !video);
  });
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
  private readonly maximizedSinceOpened = new WeakSet<BrowserWindow>();
  private readonly config: ConfigStore;
  private readonly preloadPath: string;
  private readonly canHide: () => Promise<boolean>;
  private readonly localDirs: () => LocalDirs | null;
  private readonly currentTheme: () => OmarchyTheme | null;
  private readonly onFocus: () => void;
  private readonly onWindowGone: (webContentsId: number) => void;
  private readonly onDownload: (item: DownloadItem) => void;
  private readonly registeredPartitions = new Set<string>();

  constructor(
    config: ConfigStore,
    preloadPath: string,
    canHide: () => Promise<boolean>,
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

  private recover(win: BrowserWindow): void {
    let crashedAt = 0;
    win.webContents.on("render-process-gone", (_e, { reason }) => {
      if (this.quitting || reason === "clean-exit") return;
      console.error(`a window's page stopped: ${reason}`);
      const again = Date.now() - crashedAt < CRASHED_AGAIN_MS;
      crashedAt = Date.now();
      if (!again) return win.webContents.reload();
      void dialog
        .showMessageBox(win, {
          type: "error",
          message: "This window stopped twice in a minute",
          detail: "Your threads keep running, and what you typed is saved.",
          buttons: ["Reload", "Close"],
          defaultId: 0,
          cancelId: 1,
        })
        .then(({ response }) => {
          if (win.isDestroyed()) return;
          if (response === 0) win.webContents.reload();
          else win.close();
        });
    });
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
    limitPermissions(ses);
    checkSpellingOffline(ses, app.getPath("userData"));
    ses.on("will-download", (_e, item) => this.onDownload(item));
    ses.protocol.handle(CORRA_APP_SCHEME, (req) =>
      handleCorraAppRequest(req, {
        webDir: () => this.packagedWebDir(),
        activeHubUrl: () => this.config.activeHub()?.url ?? null,
        localDirs: this.localDirs,
        themesDir: () => this.config.themesDir(),
        pictures: {
          fetch: (url, init) =>
            ses.fetch(String(url), { ...init, credentials: "omit" }),
          forget: () => ses.clearCache(),
        },
      }),
    );
  }

  private configureSecurity(win: BrowserWindow): void {
    win.webContents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
    win.webContents.setWindowOpenHandler(({ url }) => {
      openOutside(url);
      return { action: "deny" };
    });
    win.webContents.on("will-navigate", (event) => {
      if (ourPage(event.url)) return;
      event.preventDefault();
      openOutside(event.url);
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

  private configureMenu(win: BrowserWindow): void {
    win.webContents.on("context-menu", (_e, on: ContextMenuParams) => {
      if (!on.isEditable && !on.selectionText) return;
      const zoom = win.webContents.getZoomFactor();
      const framed = !!on.frame?.parent;
      send(win.webContents, "corra:edit-menu", {
        editable: on.isEditable && !framed,
        text: on.selectionText,
        framed: framed ? { x: on.x / zoom, y: on.y / zoom } : undefined,
        word: on.misspelledWord,
        suggestions: on.dictionarySuggestions.slice(0, 5),
        can: {
          undo: on.editFlags.canUndo,
          cut: on.editFlags.canCut,
          copy: on.editFlags.canCopy,
          paste: on.editFlags.canPaste,
          selectAll: on.editFlags.canSelectAll,
        },
      });
    });
  }

  edit(on: WebContents, how: Edit): void {
    switch (how.kind) {
      case "undo":
        return on.undo();
      case "cut":
        return on.cut();
      case "copy":
        return on.copy();
      case "paste":
        return on.paste();
      case "selectAll":
        return on.selectAll();
      case "correct":
        void on.replaceMisspelling(how.word);
        return;
      case "learn":
        on.session.addWordToSpellCheckerDictionary(how.word);
    }
  }

  press(from: WebContents, key: WindowKey): void {
    const win = BrowserWindow.fromWebContents(from);
    switch (key) {
      case "close":
        return win?.close();
      case "fullscreen":
        return win?.setFullScreen(!win.isFullScreen());
      case "new":
        return this.navigate("#/new");
      case "settings":
        return this.navigate("#/settings");
      case "quit":
        app.quit();
    }
  }

  savePlace(): void {
    const win = this.mainWindow;
    if (!win || win.isDestroyed()) return;
    const place = this.maximizedSinceOpened.has(win)
      ? this.config.get().windowBounds
      : undefined;
    this.config.update({
      windowBounds: {
        ...(place ?? win.getNormalBounds()),
        maximized: win.isMaximized(),
      },
    });
  }

  private async hideOrQuit(win: BrowserWindow): Promise<void> {
    if (await this.canHide()) {
      if (!win.isDestroyed()) win.hide();
      return;
    }
    this.savePlace();
    win.destroy();
  }

  private setUp(win: BrowserWindow): void {
    win.removeMenu();
    this.configureSecurity(win);
    this.configureZoom(win);
    this.configureMenu(win);
    this.recover(win);
    this.track(win);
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
    this.setUp(win);
    if (saved?.maximized) {
      this.maximizedSinceOpened.add(win);
      win.once("show", () => win.maximize());
      win.once("unmaximize", () => {
        this.maximizedSinceOpened.delete(win);
        const { maximized: _, ...place } = saved;
        win.setBounds(place);
      });
    }
    win.once("ready-to-show", () => win.show());
    win.on("close", (e) => {
      if (!this.quitting) {
        e.preventDefault();
        void this.hideOrQuit(win);
        return;
      }
      if (this.mainWindow === win) this.savePlace();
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
    if (win.webContents.isCrashed()) win.webContents.reload();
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
      this.savePlace();
      this.mainWindow = null;
    }
    this.showOrFocus();
    if (old && !old.isDestroyed()) {
      old.destroy();
    }
  }

  openThread(id: string): void {
    const popout = [...this.popouts.values()].find(
      (w) => !w.isDestroyed() && this.shown.get(w.webContents.id) === id,
    );
    if (!popout) return this.navigate(`#/t/${encodeURIComponent(id)}`);
    if (popout.isMinimized()) popout.restore();
    popout.show();
    popout.focus();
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
      ...(this.config.get().popoutSize ?? POPOUT),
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
    this.setUp(win);
    win.on("close", () => {
      const { width, height } = win.getNormalBounds();
      this.config.update({ popoutSize: { width, height } });
    });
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
