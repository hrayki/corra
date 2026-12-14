import fs from "node:fs";
import path from "node:path";
import { Menu, Notification, app } from "electron";
import type { HubToApp } from "../../../web/src/proto/HubToApp.ts";
import { enableAutoscroll, launchArgv, parseCliTrigger } from "./cli.ts";
import { ConfigStore } from "./config.ts";
import { handle, send } from "./ipc.ts";
import { LocalSocketClient, socketReachable } from "./localSocket.ts";
import { NotificationCenter } from "./notifications.ts";
import {
  pairRunner,
  restartRunner,
  runnerPaths,
  runnerStatus,
  startRunner,
} from "./runner.ts";
import type { LocalDirs } from "./protocol.ts";
import { DesktopTray } from "./tray.ts";
import {
  DesktopUpdater,
  defaultInstallDir,
  readInstalledVersion,
  relaunchOptions,
} from "./updater.ts";
import { WindowManager, registerCorraAppScheme } from "./windows.ts";

enableAutoscroll(app.commandLine);
app.setDesktopName("corra-desktop.desktop");
registerCorraAppScheme();

const gotLock = app.requestSingleInstanceLock({ argv: process.argv });
if (!gotLock) {
  app.quit();
}

const config = new ConfigStore();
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

let lastWaitingThread: string | null = null;
let localSocket: LocalSocketClient | null = null;
let localDirs: LocalDirs | null = null;
const localConnected = () => !!localSocket?.connected;
const preloadPath = path.join(__dirname, "..", "preload", "index.cjs");
const installDir = defaultInstallDir();
const currentVersion = readInstalledVersion(installDir);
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
    void restartRunner()
      .then(() => localSocket?.retryNow())
      .catch((e) => console.warn("couldn't restart the runner", e));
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
const windows = new WindowManager(
  config,
  preloadPath,
  () => tray.present(),
  () => localDirs,
);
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
    default:
      windows.showOrFocus();
  }
}

function hubsChanged(reload: boolean): void {
  tray.updateHubs(config.listHubs(), config.activeHub()?.id ?? null);
  if (reload) setImmediate(() => windows.reloadForActiveHub());
}

function registerIpc(): void {
  handle("corra:info", () => ({
    version: currentVersion,
    platform: process.platform,
  }));

  handle("corra:hubs:list", () => config.listHubs());
  handle("corra:hubs:active", () => config.activeHub());
  handle("corra:hubs:add", (_e, input) => {
    const added = config.addHub(input);
    hubsChanged(true);
    return added;
  });
  handle("corra:hubs:switch", (_e, id) => {
    const switched = config.switchHub(id);
    hubsChanged(true);
    return switched;
  });
  handle("corra:hubs:remove", (_e, id) => {
    const before = config.activeHub()?.id ?? null;
    config.removeHub(id);
    hubsChanged(before !== (config.activeHub()?.id ?? null));
    return true;
  });

  handle("corra:local:connected", async (event) => {
    const snap = await localSocket?.snapshot();
    if (snap) send(event.sender, "corra:local:message", snap);
    return localConnected();
  });
  handle("corra:local:call", (_e, body) => {
    if (!localSocket) throw new Error("corra-runner isn't installed");
    return localSocket.call(body);
  });

  handle("corra:runner:status", () => runnerStatus(localConnected()));
  handle("corra:runner:pair", async (_e, req) => {
    const res = await pairRunner(req);
    localSocket?.retryNow();
    return res;
  });
  handle("corra:runner:start", async () => {
    await startRunner();
    localSocket?.retryNow();
  });
  handle("corra:runner:restart", async () => {
    await restartRunner();
    localSocket?.retryNow();
  });

  handle("corra:updates:state", () => updater.state());
  handle("corra:updates:check", () => updater.check());
  handle("corra:updates:install", () => updater.install());

  handle("corra:windows:popout", (_e, threadId) => {
    windows.openThreadPopout(threadId);
    return true;
  });
  handle("corra:windows:active-thread", (event, threadId) => {
    windows.setShownThread(event.sender, threadId);
    return true;
  });
  handle("corra:windows:notify", (_e, payload) =>
    notifications.notify(payload, {
      onScreen: windows.threadOnScreen(),
      onClick: (id) => windows.navigate(`#/t/${encodeURIComponent(id)}`),
    }),
  );
  handle("corra:windows:tray-stats", (_e, stats) => {
    lastWaitingThread = stats.waitingThreads[0]?.id ?? null;
    tray.updateStats({ ...stats, localConnected: localConnected() });
    return true;
  });
}

async function connectLocal(): Promise<void> {
  const paths = await runnerPaths().catch((e) => {
    console.warn("couldn't ask corra-runner where its socket is", e);
    return null;
  });
  if (!paths) return;
  localDirs = { uploads: paths.uploads, blobs: paths.blobs };
  const socket = new LocalSocketClient(paths.socket);
  socket.on("message", (msg: HubToApp) =>
    windows.broadcast("corra:local:message", msg),
  );
  socket.on("connected", (up: boolean) =>
    windows.broadcast("corra:local:connected", up),
  );
  localSocket = socket;
  socket.start();
  if (fs.existsSync(paths.db) && !(await socketReachable(paths.socket))) {
    await startRunner().catch((e) =>
      console.warn("couldn't start the local runner", e),
    );
    socket.retryNow();
  }
}

if (gotLock) {
  app.setAsDefaultProtocolClient("corra");
  app.on("second-instance", (_event, argv, _cwd, data) =>
    handleAction(launchArgv(data, argv)),
  );
  app.on("open-url", (event, url) => {
    event.preventDefault();
    handleAction([url]);
  });
  app.on("window-all-closed", () => app.quit());
  app.on("before-quit", () => {
    windows.markQuitting();
    localSocket?.stop();
    tray.destroy();
  });
  app.on("activate", () => {
    windows.showOrFocus();
  });

  void app.whenReady().then(() => {
    Menu.setApplicationMenu(null);
    registerIpc();
    updater.on("state", (st) => windows.broadcast("corra:updates:state", st));
    void connectLocal();
    tray.init(windows.appIconPath());
    hubsChanged(false);
    const initial = parseCliTrigger(process.argv);
    windows.createMain(initial.kind === "navigate" ? initial.hash : undefined);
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
