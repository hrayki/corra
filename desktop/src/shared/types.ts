export type HubProfile = {
  id: string;
  name: string;
  url: string;
  machineId?: string;
  localSocket?: string;
  runnerTokenFile?: string;
};

export type WindowBounds = {
  x?: number;
  y?: number;
  width: number;
  height: number;
};

export type DesktopConfig = {
  hubs: HubProfile[];
  activeHubId: string | null;
  windowBounds?: WindowBounds;
  closeToTray: boolean;
  notifications: boolean;
  autoLaunch: boolean;
  zoomLevel: number;
};

export type DesktopUpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "downloading"
  | "verifying"
  | "restarting"
  | "up_to_date"
  | "error";

export type DesktopUpdateState = {
  status: DesktopUpdateStatus;
  currentVersion: string;
  availableVersion?: string;
  changesUrl?: string;
  progressPct?: number;
  error?: string;
};

export type RunnerServiceState = {
  installed: boolean;
  running: boolean;
  serviceManager: "systemd" | "launchd" | "none";
  unitPath?: string;
  socketPath: string;
  socketReachable: boolean;
  detail?: string;
};

export type TrayStats = {
  hubConnected: boolean;
  localConnected: boolean;
  working: number;
  waiting: number;
  waitingThreads: { id: string; title: string }[];
};

export type DesktopNotifyPayload = {
  threadId: string;
  title: string;
  body: string;
  kind: "waiting" | "done" | "error";
};

export type CliAction =
  | { kind: "focus" }
  | { kind: "toggle" }
  | { kind: "navigate"; hash: string }
  | { kind: "focus_waiting" }
  | { kind: "pair"; hub: string; code: string };

export type PairRequest = {
  hubUrl: string;
  code?: string;
  sessionToken?: string;
  name?: string;
  runnerBinary?: string;
};

export type PairResult = {
  machineId: string;
  name: string;
  hubUrl: string;
  tokenFile: string;
  serviceInstalled: boolean;
};
