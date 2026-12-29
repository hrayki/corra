import type { LocalState } from "../../../web/src/proto/LocalState.ts";

export type HubProfile = { id: string; name: string; url: string };

export type DesktopInfo = { version: string; platform: string };

export type UpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "downloading"
  | "verifying"
  | "restarting"
  | "up_to_date"
  | "failed"
  | "error";

export type UpdateState = {
  status: UpdateStatus;
  currentVersion: string;
  availableVersion?: string;
  changesUrl?: string;
  appOnly?: boolean;
  progressPct?: number;
  error?: string;
};

export type RunnerStatus = {
  installed: boolean;
  running: boolean;
  socketReachable: boolean;
  detail?: string;
  problem?: string;
};

export type PairRequest = { hubUrl: string; code: string; name?: string };

export type PairResult = {
  machineId: string;
  name: string;
  hubUrl: string;
  service: boolean;
};

export type TrayStats = {
  hubConnected: boolean;
  localConnected: boolean;
  working: number;
  waiting: number;
  waitingThreads: { id: string; title: string }[];
};

export type OmarchyTheme = {
  name: string;
  mode: "light" | "dark";
  colors: Record<string, string>;
  font?: string;
  rounding?: number;
};

export type NotifyPayload = {
  threadId: string;
  title: string;
  body: string;
  kind: "waiting" | "done" | "error";
};

export type DownloadStart = { id: string; url: string };

export type Downloading = {
  id: string;
  status: "running" | "done" | "cancelled" | "failed" | "gone";
  path: string;
  name: string;
  opens: boolean;
  got: number;
  size: number;
};

export type EditMenu = {
  editable: boolean;
  text: string;
  framed?: { x: number; y: number };
  word: string;
  suggestions: string[];
  can: Record<"undo" | "cut" | "copy" | "paste" | "selectAll", boolean>;
};

export type Edit =
  { kind: keyof EditMenu["can"] } | { kind: "correct" | "learn"; word: string };

export type WindowKey = "close" | "quit" | "new" | "settings" | "fullscreen";

export type FileHere = { id: string } | { path: string };

export type Invokes = {
  "corra:info": () => DesktopInfo;
  "corra:hubs:list": () => HubProfile[];
  "corra:hubs:active": () => HubProfile | null;
  "corra:hubs:add": (input: { name: string; url: string }) => HubProfile;
  "corra:hubs:switch": (id: string) => HubProfile;
  "corra:hubs:remove": (id: string) => boolean;
  "corra:auth:set-token": (hubUrl: string, token: string | null) => boolean;
  "corra:local:state": () => LocalState | null;
  "corra:local:open": (pipe: number) => void;
  "corra:local:send": (pipe: number, line: string) => void;
  "corra:local:close": (pipe: number) => void;
  "corra:runner:status": () => RunnerStatus;
  "corra:runner:pair": (req: PairRequest) => PairResult;
  "corra:runner:start": () => void;
  "corra:runner:restart": () => void;
  "corra:runner:claim-auto-pair": (hubId: string) => boolean;
  "corra:runner:auto-pair-failed": (hubId: string) => boolean;
  "corra:updates:state": () => UpdateState;
  "corra:updates:check": () => UpdateState;
  "corra:updates:install": () => UpdateState;
  "corra:updates:follow": (hubVersion: string) => UpdateState;
  "corra:downloads:list": () => Downloading[];
  "corra:downloads:start": (wanted: DownloadStart) => void;
  "corra:downloads:cancel": (id: string) => void;
  "corra:downloads:opens": (path: string) => boolean;
  "corra:downloads:open": (file: FileHere) => string;
  "corra:downloads:show": (file: FileHere) => string;
  "corra:windows:popout": (threadId: string) => boolean;
  "corra:windows:active-thread": (threadId: string | null) => boolean;
  "corra:windows:notify": (payload: NotifyPayload) => boolean;
  "corra:windows:tray-stats": (stats: TrayStats) => boolean;
  "corra:windows:press": (key: WindowKey) => void;
  "corra:windows:edit": (how: Edit) => void;
  "corra:omarchy:theme": () => OmarchyTheme | null;
};

export type Events = {
  "corra:local:line": { pipe: number; line: string };
  "corra:local:connected": { pipe: number; up: boolean };
  "corra:local:changed": LocalState | null;
  "corra:updates:state": UpdateState;
  "corra:updates:swapped": null;
  "corra:downloads:changed": Downloading;
  "corra:navigate": string;
  "corra:edit-menu": EditMenu;
  "corra:omarchy:theme": OmarchyTheme | null;
};

type Invoke<C extends keyof Invokes> = (
  ...args: Parameters<Invokes[C]>
) => Promise<ReturnType<Invokes[C]>>;

type Listen<E extends keyof Events> = (
  cb: (payload: Events[E]) => void,
) => () => void;

export type CorraDesktopApi = {
  info: Invoke<"corra:info">;
  hubs: {
    list: Invoke<"corra:hubs:list">;
    active: Invoke<"corra:hubs:active">;
    add: Invoke<"corra:hubs:add">;
    switch: Invoke<"corra:hubs:switch">;
    remove: Invoke<"corra:hubs:remove">;
  };
  auth: {
    setToken: Invoke<"corra:auth:set-token">;
  };
  local: {
    state: Invoke<"corra:local:state">;
    open: Invoke<"corra:local:open">;
    send: Invoke<"corra:local:send">;
    close: Invoke<"corra:local:close">;
    onLine: Listen<"corra:local:line">;
    onConnected: Listen<"corra:local:connected">;
    onChanged: Listen<"corra:local:changed">;
  };
  runner: {
    status: Invoke<"corra:runner:status">;
    pair: Invoke<"corra:runner:pair">;
    start: Invoke<"corra:runner:start">;
    restart: Invoke<"corra:runner:restart">;
    claimAutoPair: Invoke<"corra:runner:claim-auto-pair">;
    autoPairFailed: Invoke<"corra:runner:auto-pair-failed">;
  };
  updates: {
    state: Invoke<"corra:updates:state">;
    check: Invoke<"corra:updates:check">;
    install: Invoke<"corra:updates:install">;
    follow: Invoke<"corra:updates:follow">;
    onState: Listen<"corra:updates:state">;
    onSwapped: Listen<"corra:updates:swapped">;
  };
  downloads: {
    list: Invoke<"corra:downloads:list">;
    start: Invoke<"corra:downloads:start">;
    cancel: Invoke<"corra:downloads:cancel">;
    opens: Invoke<"corra:downloads:opens">;
    open: Invoke<"corra:downloads:open">;
    show: Invoke<"corra:downloads:show">;
    onChanged: Listen<"corra:downloads:changed">;
  };
  windows: {
    popOutThread: Invoke<"corra:windows:popout">;
    setActiveThread: Invoke<"corra:windows:active-thread">;
    notify: Invoke<"corra:windows:notify">;
    setTrayStats: Invoke<"corra:windows:tray-stats">;
    press: Invoke<"corra:windows:press">;
    edit: Invoke<"corra:windows:edit">;
    onEditMenu: Listen<"corra:edit-menu">;
  };
  omarchy: {
    theme: Invoke<"corra:omarchy:theme">;
    onTheme: Listen<"corra:omarchy:theme">;
  };
  onNavigate: Listen<"corra:navigate">;
};
