import type { DesktopNotifyPayload } from "../shared/types.ts";

export type ShowNotification = (
  payload: DesktopNotifyPayload,
  onClick: () => void,
) => boolean;

const SAME_WITHIN_MS = 10_000;

export function shouldSuppressNotification(opts: {
  enabled: boolean;
  windowFocused: boolean;
  activeThreadId: string | null;
  payloadThreadId: string;
}): boolean {
  if (!opts.enabled) return true;
  if (opts.windowFocused && opts.activeThreadId === opts.payloadThreadId)
    return true;
  return false;
}

export class NotificationCenter {
  private enabled = true;
  private recent = new Map<string, number>();
  private show: ShowNotification;
  private now: () => number;

  constructor(show: ShowNotification, now: () => number = Date.now) {
    this.show = show;
    this.now = now;
  }

  setEnabled(on: boolean): void {
    this.enabled = on;
  }

  notify(
    payload: DesktopNotifyPayload,
    ctx: {
      windowFocused: boolean;
      activeThreadId: string | null;
      onClick: (threadId: string) => void;
    },
  ): boolean {
    if (
      shouldSuppressNotification({
        enabled: this.enabled,
        windowFocused: ctx.windowFocused,
        activeThreadId: ctx.activeThreadId,
        payloadThreadId: payload.threadId,
      })
    ) {
      return false;
    }
    const at = this.now();
    for (const [key, shown] of this.recent) {
      if (at - shown >= SAME_WITHIN_MS) this.recent.delete(key);
    }
    const key = JSON.stringify([
      payload.threadId,
      payload.kind,
      payload.title,
      payload.body,
    ]);
    if (this.recent.has(key)) return false;
    if (!this.show(payload, () => ctx.onClick(payload.threadId))) return false;
    this.recent.set(key, at);
    return true;
  }
}
