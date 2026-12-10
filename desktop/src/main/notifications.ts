import type { NotifyPayload } from "../shared/bridge.ts";

export type ShowNotification = (
  payload: NotifyPayload,
  onClick: () => void,
) => boolean;

const SAME_WITHIN_MS = 10_000;

export class NotificationCenter {
  private recent = new Map<string, number>();
  private show: ShowNotification;
  private now: () => number;

  constructor(show: ShowNotification, now: () => number = Date.now) {
    this.show = show;
    this.now = now;
  }

  notify(
    payload: NotifyPayload,
    ctx: { onScreen: string | null; onClick: (threadId: string) => void },
  ): boolean {
    if (ctx.onScreen === payload.threadId) return false;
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
