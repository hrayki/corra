import type { CorraDesktopApi } from "../../../desktop/src/shared/bridge.ts";

export const desks = new Map<string, Partial<CorraDesktopApi>>();

const mine = new URL(import.meta.url).searchParams.get("app") ?? "";

export function desktop(): CorraDesktopApi | null {
  const all = (globalThis as { corraDesks?: typeof desks }).corraDesks;
  return (all?.get(mine) as CorraDesktopApi) ?? null;
}
