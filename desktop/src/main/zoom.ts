export const ZOOM_MIN = -3;
export const ZOOM_MAX = 3;
export const ZOOM_STEP = 0.5;

export type ZoomInput = {
  type: string;
  key: string;
  code: string;
  control: boolean;
  meta: boolean;
  alt: boolean;
};

export function clampZoom(level: number): number {
  if (!Number.isFinite(level)) return 0;
  return Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, level));
}

export function zoomAfter(
  input: ZoomInput,
  current: number,
  platform: NodeJS.Platform = process.platform,
): number | null {
  if (input.type !== "keyDown" || input.alt) return null;
  if (!(platform === "darwin" ? input.meta : input.control)) return null;
  if (input.key === "0" || input.code === "Digit0" || input.code === "Numpad0")
    return 0;
  if (
    input.key === "-" ||
    input.code === "Minus" ||
    input.code === "NumpadSubtract"
  )
    return clampZoom(current - ZOOM_STEP);
  if (
    input.key === "=" ||
    input.key === "+" ||
    input.code === "Equal" ||
    input.code === "NumpadAdd"
  )
    return clampZoom(current + ZOOM_STEP);
  return null;
}

export function zoomFactor(level: number): number {
  return Math.pow(1.2, clampZoom(level));
}
