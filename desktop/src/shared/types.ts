export type WindowBounds = {
  x?: number;
  y?: number;
  width: number;
  height: number;
};

export type CliAction =
  | { kind: "focus" }
  | { kind: "toggle" }
  | { kind: "navigate"; hash: string }
  | { kind: "focus_waiting" };
