export type WindowSize = { width: number; height: number };

export type WindowBounds = WindowSize & {
  x?: number;
  y?: number;
  maximized?: boolean;
};

export type CliAction =
  | { kind: "focus" }
  | { kind: "toggle" }
  | { kind: "navigate"; hash: string }
  | { kind: "focus_waiting" };
