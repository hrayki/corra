import { ipcMain, type IpcMainInvokeEvent, type WebContents } from "electron";
import type { Events, Invokes } from "../shared/bridge.ts";

let ours: (page: string) => boolean = () => false;

export function answerOnly(page: (url: string) => boolean): void {
  ours = page;
}

export function handle<C extends keyof Invokes>(
  channel: C,
  fn: (
    event: IpcMainInvokeEvent,
    ...args: Parameters<Invokes[C]>
  ) => ReturnType<Invokes[C]> | Promise<ReturnType<Invokes[C]>>,
): void {
  ipcMain.handle(channel, (event, ...args) => {
    const from = event.senderFrame;
    if (!from || from.parent || !ours(from.url)) {
      throw new Error(`${channel} answers only Corra's own page`);
    }
    return fn(event, ...(args as Parameters<Invokes[C]>));
  });
}

export function send<E extends keyof Events>(
  to: WebContents,
  channel: E,
  payload: Events[E],
): void {
  if (!to.isDestroyed()) to.send(channel, payload);
}
