import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { Menu, Notification, app, shell, webContents } from "electron";
import { enableAutoscroll, launchArgv, parseCliTrigger } from "./cli.ts";
import { ConfigStore } from "./config.ts";
import { Downloads, downloadsFolder, opens } from "./downloads.ts";
import { answerOnly, handle, send } from "./ipc.ts";
import type { FileHere } from "../shared/bridge.ts";
import { WindowPipes } from "./localPipe.ts";
import { LocalSocketClient, socketReachable } from "./localSocket.ts";
import { NotificationCenter } from "./notifications.ts";
import { OmarchyWatcher, omarchyFolders } from "./omarchy.ts";
import {
  ensureRunner,
  pairRunner,
  restartRunner,
  runnerPaths,
  runnerStatus,
  startRunner,
} from "./runner.ts";
import type { HubToApp } from "../../../web/src/proto/HubToApp.ts";
import { setHubAuthToken, type LocalDirs } from "./protocol.ts";
import { placeDictionaries } from "./spelling.ts";
import { DesktopTray } from "./tray.ts";
import {
  DesktopUpdater,
  defaultInstallDir,
  readInstalledVersion,
  relaunchOptions,
} from "./updater.ts";
import { WindowManager, ourPage, registerCorraAppScheme } from "./windows.ts";

enableAutoscroll(app.commandLine);
app.setDesktopName("corra-desktop.desktop");
registerCorraAppScheme();

const gotLock = app.requestSingleInstanceLock({ argv: process.argv });
if (!gotLock) {
  app.quit();
}

try {
  const bundled = path.join(app.getAppPath(), "dictionaries");
  placeDictionaries(bundled, app.getPath("userData"));
} catch (e) {
  console.warn("couldn't put the spelling dictionaries in place", e);
}

const config = new ConfigStore();
const notifications = new NotificationCenter((payload, heard) => {
  if (!Notification.isSupported()) return null;
  const n = new Notification({
    title: payload.title,
    body: payload.body,
    silent: payload.kind === "done",
  });
  n.on("click", heard.clicked);
  n.on("close", heard.gone);
  n.show();
  return n;
});

let lastWaitingThread: string | null = null;
let localSocket: LocalSocketClient | null = null;
let localDirs: LocalDirs | null = null;
let runnerReady: Promise<void> = Promise.resolve();
let runnerStartup: Promise<void> = Promise.resolve();
let runnerProblem: string | undefined;
const RUNNER_BOOT_WAIT_MS = 3_000;
const localConnected = () => !!localSocket?.connected;
const preloadPath = path.join(__dirname, "..", "preload", "index.cjs");
const installDir = defaultInstallDir();
const currentVersion = readInstalledVersion(installDir);
const tray = new DesktopTray({
  onShow: () => windows.showOrFocus(),
  onNewThread: () => windows.navigate("#/new"),
  onOpenThread: (id) => windows.openThread(id),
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
const omarchy = new OmarchyWatcher({
  folders: omarchyFolders(),
  delayMs: 250,
  onTheme: (theme) => windows.broadcast("corra:omarchy:theme", theme),
});
const pipes = new WindowPipes(
  async () => {
    await runnerStartup;
    return localSocket?.path ?? null;
  },
  (windowId, event) => {
    const wc = webContents.fromId(windowId);
    if (!wc || wc.isDestroyed()) return;
    if (event.kind === "line") {
      send(wc, "corra:local:line", { pipe: event.pipe, line: event.line });
    } else {
      send(wc, "corra:local:connected", { pipe: event.pipe, up: event.up });
    }
  },
);
const downloads = new Downloads(
  () => downloadsFolder(app.getPath("downloads"), app.getPath("home")),
  (state) => windows.broadcast("corra:downloads:changed", state),
);
const windows = new WindowManager(
  config,
  preloadPath,
  () => tray.hosted(),
  () => localDirs,
  {
    currentTheme: () => omarchy.latest(),
    onFocus: () => {
      void omarchy.refresh();
      notifications.read(windows.threadOnScreen());
    },
    onWindowGone: (id) => pipes.closeWindow(id),
    onDownload: (item) => downloads.began(item),
  },
);
const updater = new DesktopUpdater({
  currentVersion,
  installDir,
  onRelaunch: () => {
    windows.savePlace();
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
        windows.openThread(lastWaitingThread);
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
    version: updater.state().currentVersion,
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
  handle("corra:auth:set-token", (_e, hubUrl, token) => {
    setHubAuthToken(hubUrl, token);
    return true;
  });

  handle("corra:local:state", async () => {
    await Promise.race([runnerStartup, sleep(RUNNER_BOOT_WAIT_MS)]);
    const snap = await localSocket?.snapshot();
    if (!snap || snap.t !== "snapshot") return null;
    return snap.local ?? null;
  });
  handle("corra:local:open", async (event, pipe) => {
    await pipes.open(event.sender.id, pipe);
  });
  handle("corra:local:send", (event, pipe, line) => {
    pipes.send(event.sender.id, pipe, line);
  });
  handle("corra:local:close", (event, pipe) => {
    pipes.close(event.sender.id, pipe);
  });

  handle("corra:runner:status", async () => {
    await runnerReady;
    const st = await runnerStatus(localConnected()).catch((e: Error) => ({
      installed: false,
      running: false,
      socketReachable: localConnected(),
      problem: e.message,
    }));
    return runnerProblem ? { ...st, problem: runnerProblem } : st;
  });
  handle("corra:runner:pair", async (_e, req) => {
    const res = await pairRunner(req);
    localSocket?.retryNow();
    return res;
  });
  handle("corra:runner:start", async () => {
    await runnerReady;
    await connectLocal();
  });
  handle("corra:runner:restart", async () => {
    await restartRunner();
    localSocket?.retryNow();
  });
  handle("corra:runner:claim-auto-pair", (_e, hubId) =>
    config.claimAutoPair(hubId),
  );
  handle("corra:runner:auto-pair-failed", (_e, hubId) => {
    config.autoPairFailed(hubId);
    return true;
  });

  handle("corra:updates:state", () => updater.state());
  handle("corra:updates:check", () => updater.check());
  handle("corra:updates:install", () => updater.install());
  handle("corra:updates:follow", (_e, version) => updater.follow(version));

  const found = (file: FileHere): string | null => {
    if ("id" in file) return downloads.file(file.id);
    const at = file.path.replace(/^~(?=\/)/, app.getPath("home"));
    return path.isAbsolute(at) && fs.existsSync(at) ? at : null;
  };
  const gone = "That file isn't there any more.";
  handle("corra:downloads:list", () => downloads.list());
  handle("corra:downloads:start", (event, wanted) => {
    const url = new URL(wanted.url, event.sender.getURL()).toString();
    downloads.start(event.sender, { id: wanted.id, url });
  });
  handle("corra:downloads:cancel", (_e, id) => downloads.cancel(id));
  handle("corra:downloads:opens", (_e, file) => opens(file));
  handle("corra:downloads:open", (_e, file) => {
    const at = found(file);
    if (!at) return gone;
    if (!opens(at)) return "Corra doesn't open files like this one.";
    return shell.openPath(at);
  });
  handle("corra:downloads:show", (_e, file) => {
    const at = found(file);
    if (at) shell.showItemInFolder(at);
    return at ? "" : gone;
  });

  handle("corra:windows:popout", (_e, threadId) => {
    windows.openThreadPopout(threadId);
    return true;
  });
  handle("corra:windows:active-thread", (event, threadId) => {
    windows.setShownThread(event.sender, threadId);
    notifications.read(windows.threadOnScreen());
    return true;
  });
  handle("corra:windows:notify", (_e, payload) =>
    notifications.notify(payload, {
      onScreen: windows.threadOnScreen(),
      onClick: (id) => windows.openThread(id),
    }),
  );
  handle("corra:windows:tray-stats", (_e, stats) => {
    lastWaitingThread = stats.waitingThreads[0]?.id ?? null;
    tray.updateStats({ ...stats, localConnected: localConnected() });
    return true;
  });

  handle("corra:windows:press", (event, key) =>
    windows.press(event.sender, key),
  );
  handle("corra:windows:edit", (event, how) => windows.edit(event.sender, how));

  handle("corra:omarchy:theme", () => omarchy.current());
}

async function checkRunner(): Promise<void> {
  const res = await ensureRunner({ version: currentVersion });
  if (res.kind === "failed") {
    runnerProblem = res.error;
    console.warn(res.error);
  } else if (res.kind === "installed") {
    console.info(`installed corra-runner ${currentVersion} at ${res.path}`);
  }
}

async function waitForSocket(
  socketPath: string,
  timeoutMs = 5000,
): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await socketReachable(socketPath, 250)) return true;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return false;
}

function waitLocalConnected(
  socket: LocalSocketClient,
  timeoutMs = 6000,
): Promise<void> {
  if (socket.connected) return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      socket.off("connected", on);
      resolve();
    };
    const on = (up: boolean) => {
      if (up) done();
    };
    const timer = setTimeout(done, timeoutMs);
    socket.on("connected", on);
  });
}

async function connectLocal(): Promise<void> {
  const paths = await runnerPaths();
  localDirs = { uploads: paths.uploads, blobs: paths.blobs };
  let socket = localSocket;
  if (!socket) {
    socket = new LocalSocketClient(paths.socket);
    localSocket = socket;
    socket.on("connected", (up: boolean) => {
      if (!up) windows.broadcast("corra:local:changed", null);
    });
    socket.on("message", (msg: HubToApp) => {
      if (msg.t === "snapshot" && msg.local) {
        windows.broadcast("corra:local:changed", msg.local);
      }
    });
    socket.start();
  }
  if (!(await socketReachable(paths.socket))) {
    await startRunner();
    await waitForSocket(paths.socket);
    socket.retryNow();
  }
  await waitLocalConnected(socket);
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
    pipes.closeAll();
    localSocket?.stop();
    tray.destroy();
    omarchy.stop();
  });
  app.on("activate", () => {
    windows.showOrFocus();
  });

  void app.whenReady().then(() => {
    Menu.setApplicationMenu(null);
    runnerReady = checkRunner();
    answerOnly(ourPage);
    registerIpc();
    updater.tidy();
    updater.on("state", (st) => windows.broadcast("corra:updates:state", st));
    updater.on("swapped", () =>
      windows.broadcast("corra:updates:swapped", null),
    );
    runnerStartup = runnerReady
      .then(connectLocal)
      .catch((e) => console.warn("couldn't start the local runner", e));
    tray.init(windows.appIconPath());
    hubsChanged(false);
    void omarchy.start();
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
