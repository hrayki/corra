import { contextBridge, ipcRenderer } from "electron";
import type { CorraDesktopApi, Events, Invokes } from "../shared/bridge.ts";

function invoke<C extends keyof Invokes>(channel: C) {
  return (...args: Parameters<Invokes[C]>): Promise<ReturnType<Invokes[C]>> =>
    ipcRenderer.invoke(channel, ...args);
}

function listen<E extends keyof Events>(channel: E) {
  return (cb: (payload: Events[E]) => void) => {
    const handler = (_e: Electron.IpcRendererEvent, payload: Events[E]) =>
      cb(payload);
    ipcRenderer.on(channel, handler);
    return () => {
      ipcRenderer.removeListener(channel, handler);
    };
  };
}

const api: CorraDesktopApi = {
  info: invoke("corra:info"),
  hubs: {
    list: invoke("corra:hubs:list"),
    active: invoke("corra:hubs:active"),
    add: invoke("corra:hubs:add"),
    switch: invoke("corra:hubs:switch"),
    remove: invoke("corra:hubs:remove"),
  },
  auth: {
    setToken: invoke("corra:auth:set-token"),
  },
  local: {
    state: invoke("corra:local:state"),
    open: invoke("corra:local:open"),
    send: invoke("corra:local:send"),
    close: invoke("corra:local:close"),
    onLine: listen("corra:local:line"),
    onConnected: listen("corra:local:connected"),
    onChanged: listen("corra:local:changed"),
  },
  runner: {
    status: invoke("corra:runner:status"),
    pair: invoke("corra:runner:pair"),
    start: invoke("corra:runner:start"),
    restart: invoke("corra:runner:restart"),
    claimAutoPair: invoke("corra:runner:claim-auto-pair"),
    autoPairFailed: invoke("corra:runner:auto-pair-failed"),
  },
  updates: {
    state: invoke("corra:updates:state"),
    check: invoke("corra:updates:check"),
    install: invoke("corra:updates:install"),
    follow: invoke("corra:updates:follow"),
    onState: listen("corra:updates:state"),
    onSwapped: listen("corra:updates:swapped"),
  },
  downloads: {
    list: invoke("corra:downloads:list"),
    start: invoke("corra:downloads:start"),
    cancel: invoke("corra:downloads:cancel"),
    opens: invoke("corra:downloads:opens"),
    open: invoke("corra:downloads:open"),
    show: invoke("corra:downloads:show"),
    onChanged: listen("corra:downloads:changed"),
  },
  windows: {
    popOutThread: invoke("corra:windows:popout"),
    setActiveThread: invoke("corra:windows:active-thread"),
    notify: invoke("corra:windows:notify"),
    setTrayStats: invoke("corra:windows:tray-stats"),
    press: invoke("corra:windows:press"),
    edit: invoke("corra:windows:edit"),
    onEditMenu: listen("corra:edit-menu"),
  },
  omarchy: {
    theme: invoke("corra:omarchy:theme"),
    onTheme: listen("corra:omarchy:theme"),
  },
  onNavigate: listen("corra:navigate"),
};

contextBridge.exposeInMainWorld("corraDesktop", api);
