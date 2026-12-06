import { contextBridge, ipcRenderer } from "electron";
import type {
  DesktopNotifyPayload,
  DesktopUpdateState,
  PairRequest,
  TrayStats,
} from "../shared/types.ts";

function subscribe<T>(channel: string, cb: (payload: T) => void): () => void {
  const handler = (_event: Electron.IpcRendererEvent, payload: T) =>
    cb(payload);
  ipcRenderer.on(channel, handler);
  return () => ipcRenderer.removeListener(channel, handler);
}

contextBridge.exposeInMainWorld("corraDesktop", {
  info: () => ipcRenderer.invoke("corra:info"),
  hubs: {
    list: () => ipcRenderer.invoke("corra:hubs:list"),
    active: () => ipcRenderer.invoke("corra:hubs:active"),
    add: (input: { name: string; url: string }) =>
      ipcRenderer.invoke("corra:hubs:add", input),
    switch: (id: string) => ipcRenderer.invoke("corra:hubs:switch", id),
    remove: (id: string) => ipcRenderer.invoke("corra:hubs:remove", id),
  },
  local: {
    connected: () => ipcRenderer.invoke("corra:local:connected"),
    call: <T = unknown>(body: Record<string, unknown>) =>
      ipcRenderer.invoke("corra:local:call", body) as Promise<T>,
    onMessage: (cb: (msg: Record<string, unknown>) => void) =>
      subscribe<Record<string, unknown>>("corra:local:message", cb),
    onConnected: (cb: (up: boolean) => void) =>
      subscribe<boolean>("corra:local:connected", cb),
  },
  runner: {
    status: () => ipcRenderer.invoke("corra:runner:status"),
    pair: (req: PairRequest) => ipcRenderer.invoke("corra:runner:pair", req),
    start: () => ipcRenderer.invoke("corra:runner:start"),
    startLocal: () => ipcRenderer.invoke("corra:runner:start-local"),
    stop: () => ipcRenderer.invoke("corra:runner:stop"),
    restart: () => ipcRenderer.invoke("corra:runner:restart"),
    logs: (lines?: number) => ipcRenderer.invoke("corra:runner:logs", lines),
  },
  updates: {
    state: () =>
      ipcRenderer.invoke("corra:updates:state") as Promise<DesktopUpdateState>,
    check: () =>
      ipcRenderer.invoke("corra:updates:check") as Promise<DesktopUpdateState>,
    install: () =>
      ipcRenderer.invoke(
        "corra:updates:install",
      ) as Promise<DesktopUpdateState>,
    onState: (cb: (state: DesktopUpdateState) => void) =>
      subscribe<DesktopUpdateState>("corra:updates:state", cb),
  },
  windows: {
    popOutThread: (threadId: string) =>
      ipcRenderer.invoke("corra:windows:popout", threadId),
    setActiveThread: (threadId: string | null) =>
      ipcRenderer.invoke("corra:windows:active-thread", threadId),
    notify: (payload: DesktopNotifyPayload) =>
      ipcRenderer.invoke("corra:windows:notify", payload),
    setTrayStats: (stats: TrayStats) =>
      ipcRenderer.invoke("corra:windows:tray-stats", stats),
  },
  onNavigate: (cb: (hash: string) => void) =>
    subscribe<string>("corra:navigate", cb),
});
