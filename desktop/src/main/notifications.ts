import type { NotifyPayload } from "../shared/bridge.ts";

export type Shown = { close(): void };

export type ShowNotification = (
  payload: NotifyPayload,
  heard: { clicked: () => void; gone: () => void },
) => Shown | null;

const SAME_WITHIN_MS = 10_000;

export class NotificationCenter {
  private recent = new Map<string, number>();
  private onDesk = new Map<string, Shown>();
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
    const thread = payload.threadId;
    if (ctx.onScreen === thread) return false;
    const at = this.now();
    for (const [key, shown] of this.recent) {
      if (at - shown >= SAME_WITHIN_MS) this.recent.delete(key);
    }
    const key = JSON.stringify([
      thread,
      payload.kind,
      payload.title,
      payload.body,
    ]);
    if (this.recent.has(key)) return false;
    const gone = () => {
      if (this.onDesk.get(thread) === shown) this.onDesk.delete(thread);
    };
    const shown = this.show(payload, {
      clicked: () => {
        gone();
        ctx.onClick(thread);
      },
      gone,
    });
    if (!shown) return false;
    this.read(thread);
    this.onDesk.set(thread, shown);
    this.recent.set(key, at);
    return true;
  }

  read(thread: string | null): void {
    if (thread === null) return;
    const shown = this.onDesk.get(thread);
    this.onDesk.delete(thread);
    shown?.close();
  }
}
