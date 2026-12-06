import { Notification } from "electron";
import type { DesktopNotifyPayload } from "../shared/types.ts";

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
    if (!Notification.isSupported()) return false;
    const n = new Notification({
      title: payload.title,
      body: payload.body,
      silent: payload.kind === "done",
    });
    n.on("click", () => ctx.onClick(payload.threadId));
    n.show();
    return true;
  }
}
