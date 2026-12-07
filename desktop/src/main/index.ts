import fs from "node:fs";
import path from "node:path";
import { Menu, Notification, app, ipcMain, safeStorage } from "electron";
import type {
  DesktopNotifyPayload,
  PairRequest,
  TrayStats,
} from "../shared/types.ts";
import { ConfigStore, SecretBox } from "./config.ts";
import {
  LocalSocketClient,
  defaultLocalSocketPath,
  socketReachable,
} from "./localSocket.ts";
import { NotificationCenter } from "./notifications.ts";
import {
  controlRunnerService,
  defaultLocalDbPath,
  pairThisComputer,
  queryRunnerService,
  readRunnerLogs,
  startLocalRunner,
} from "./service.ts";
import { DesktopTray } from "./tray.ts";
import {
  DesktopUpdater,
  defaultInstallDir,
  readInstalledVersion,
  relaunchOptions,
} from "./updater.ts";
import { applyChromiumFlags, parseCliTrigger } from "./wayland.ts";
import { WindowManager, registerCorraAppScheme } from "./windows.ts";

applyChromiumFlags(app.commandLine);
if (process.platform === "linux") {
  app.setDesktopName("corra-desktop.desktop");
}
registerCorraAppScheme();

const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
}

const config = new ConfigStore();
const secrets = new SecretBox(undefined, safeStorage);
const notifications = new NotificationCenter((payload, onClick) => {
  if (!Notification.isSupported()) return false;
  const n = new Notification({
    title: payload.title,
    body: payload.body,
    silent: payload.kind === "done",
  });
  n.on("click", onClick);
  n.show();
  return true;
});
notifications.setEnabled(config.get().notifications);

let lastWaitingThread: string | null = null;
const localSocket = new LocalSocketClient(
  config.activeHub()?.localSocket || defaultLocalSocketPath(),
);
const preloadPath = path.join(__dirname, "..", "preload", "index.cjs");
const windows = new WindowManager(config, preloadPath);
const installDir = defaultInstallDir();
const currentVersion = readInstalledVersion(installDir);
const updater = new DesktopUpdater({
  currentVersion,
  installDir,
  onRelaunch: () => {
    windows.markQuitting();
    const opts = relaunchOptions(installDir, process.argv);
    app.relaunch(opts.execPath ? opts : undefined);
    app.exit(0);
  },
});

const tray = new DesktopTray({
  onShow: () => windows.showOrFocus(),
  onNewThread: () => windows.navigate("#/new"),
  onOpenThread: (id) => windows.navigate(`#/t/${encodeURIComponent(id)}`),
  onSwitchHub: (id) => {
    config.switchHub(id);
    tray.updateHubs(config.listHubs(), id);
    windows.reloadForActiveHub();
  },
  onRestartRunner: () => {
    void controlRunnerService("restart").catch(() => undefined);
  },
  onCheckUpdates: () => {
    void updater.check();
    windows.showOrFocus();
  },
  onQuit: () => {
    windows.markQuitting();
    app.quit();
  },
});

function handleAction(argv: readonly string[]): void {
  const action = parseCliTrigger(argv);
  switch (action.kind) {
    case "toggle":
      windows.toggle();
      return;
    case "navigate":
      windows.navigate(action.hash);
      return;
    case "focus_waiting":
      if (lastWaitingThread) {
        windows.navigate(`#/t/${encodeURIComponent(lastWaitingThread)}`);
      } else {
        windows.showOrFocus();
      }
      return;
    case "pair":
      windows.showOrFocus();
      void pairThisComputer(
        { hubUrl: action.hub, code: action.code },
        { socketPath: localSocket.path },
      )
        .then((res) => {
          config.addHub({
            name: new URL(res.hubUrl).host,
            url: res.hubUrl,
            machineId: res.machineId,
            runnerTokenFile: res.tokenFile,
          });
          tray.updateHubs(config.listHubs(), config.activeHub()?.id ?? null);
          localSocket.retryNow();
          windows.reloadForActiveHub();
        })
        .catch(() => undefined);
      return;
    default:
      windows.showOrFocus();
  }
}

function registerIpc(): void {
  ipcMain.handle("corra:info", () => ({
    version: currentVersion,
    platform: process.platform,
    keyringAvailable: secrets.usingKeyring(),
  }));

  ipcMain.handle("corra:hubs:list", () => config.listHubs());
  ipcMain.handle("corra:hubs:active", () => config.activeHub());
  ipcMain.handle(
    "corra:hubs:add",
    (_e, input: { name: string; url: string }) => {
      const added = config.addHub(input);
      tray.updateHubs(config.listHubs(), added.id);
      setImmediate(() => windows.reloadForActiveHub());
      return added;
    },
  );
  ipcMain.handle("corra:hubs:switch", (_e, id: string) => {
    const switched = config.switchHub(id);
    tray.updateHubs(config.listHubs(), switched.id);
    setImmediate(() => windows.reloadForActiveHub());
    return switched;
  });
  ipcMain.handle("corra:hubs:remove", (_e, id: string) => {
    const prevActive = config.activeHub()?.id ?? null;
    config.removeHub(id);
    const nextActive = config.activeHub()?.id ?? null;
    tray.updateHubs(config.listHubs(), nextActive);
    if (prevActive !== nextActive) {
      setImmediate(() => windows.reloadForActiveHub());
    }
    return true;
  });

  ipcMain.handle("corra:local:connected", async (event) => {
    const snap = await localSocket.snapshot();
    if (snap && !event.sender.isDestroyed()) {
      event.sender.send("corra:local:message", snap);
    }
    return localSocket.connected;
  });
  ipcMain.handle("corra:local:call", (_e, body: Record<string, unknown>) =>
    localSocket.call(body ?? {}),
  );

  ipcMain.handle("corra:runner:status", () =>
    queryRunnerService(localSocket.connected, localSocket.path),
  );
  ipcMain.handle("corra:runner:pair", async (_e, req: PairRequest) => {
    const res = await pairThisComputer(req, { socketPath: localSocket.path });
    const active = config.activeHub();
    config.addHub({
      name: active?.name ?? new URL(res.hubUrl).host,
      url: active?.url ?? res.hubUrl,
      machineId: res.machineId,
      runnerTokenFile: res.tokenFile,
    });
    tray.updateHubs(config.listHubs(), config.activeHub()?.id ?? null);
    localSocket.retryNow();
    return res;
  });
  ipcMain.handle("corra:runner:start", async () => {
    await controlRunnerService("start");
    localSocket.retryNow();
  });
  ipcMain.handle("corra:runner:start-local", async () => {
    await startLocalRunner(localSocket.path);
    localSocket.retryNow();
  });
  ipcMain.handle("corra:runner:stop", () => controlRunnerService("stop"));
  ipcMain.handle("corra:runner:restart", async () => {
    await controlRunnerService("restart");
    localSocket.retryNow();
  });
  ipcMain.handle("corra:runner:logs", (_e, lines?: number) =>
    readRunnerLogs(lines),
  );

  ipcMain.handle("corra:updates:state", () => updater.state());
  ipcMain.handle("corra:updates:check", () => updater.check());
  ipcMain.handle("corra:updates:install", () => updater.install());

  ipcMain.handle("corra:windows:popout", (_e, threadId: string) => {
    windows.openThreadPopout(threadId);
    return true;
  });
  ipcMain.handle(
    "corra:windows:active-thread",
    (_e, threadId: string | null) => {
      windows.setActiveThread(threadId);
      return true;
    },
  );
  ipcMain.handle(
    "corra:windows:notify",
    (_e, payload: DesktopNotifyPayload) => {
      const focus = windows.currentFocus();
      return notifications.notify(payload, {
        ...focus,
        onClick: (id) => windows.navigate(`#/t/${encodeURIComponent(id)}`),
      });
    },
  );
  ipcMain.handle("corra:windows:tray-stats", (_e, stats: TrayStats) => {
    lastWaitingThread = stats.waitingThreads[0]?.id ?? null;
    tray.updateStats({ ...stats, localConnected: localSocket.connected });
    return true;
  });
}

if (gotLock) {
  app.setAsDefaultProtocolClient("corra");
  app.on("second-instance", (_event, argv) => handleAction(argv));
  app.on("open-url", (event, url) => {
    event.preventDefault();
    handleAction([url]);
  });
  app.on("window-all-closed", () => {
    if (process.platform !== "darwin" && !config.get().closeToTray) {
      app.quit();
    }
  });
  app.on("before-quit", () => {
    windows.markQuitting();
    localSocket.stop();
    tray.destroy();
  });
  app.on("activate", () => {
    windows.showOrFocus();
  });

  void app.whenReady().then(() => {
    if (process.platform !== "darwin") {
      Menu.setApplicationMenu(null);
    }
    registerIpc();
    localSocket.on("message", (msg: Record<string, unknown>) => {
      windows.broadcast("corra:local:message", msg);
    });
    localSocket.on("connected", (up: boolean) => {
      windows.broadcast("corra:local:connected", up);
    });
    updater.on("state", (st) => {
      windows.broadcast("corra:updates:state", st);
    });
    if (fs.existsSync(defaultLocalDbPath())) {
      void socketReachable(localSocket.path).then(async (up) => {
        if (up) return;
        await startLocalRunner(localSocket.path).catch(() => undefined);
        localSocket.retryNow();
      });
    }
    localSocket.start();
    tray.init(windows.appIconPath());
    tray.updateHubs(config.listHubs(), config.activeHub()?.id ?? null);
    windows.createMain();
    const initial = parseCliTrigger(process.argv);
    if (initial.kind === "navigate") {
      windows.navigate(initial.hash);
    }
    if (currentVersion !== "dev" || process.env.CORRA_CHECK_UPDATES === "1") {
      void updater.check();
      setInterval(
        () => {
          void updater.check();
        },
        3 * 60 * 60 * 1000,
      ).unref();
    }
  });
}
