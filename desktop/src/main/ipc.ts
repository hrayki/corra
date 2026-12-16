import { ipcMain, type IpcMainInvokeEvent, type WebContents } from "electron";
import type { Events, Invokes } from "../shared/bridge.ts";

export function handle<C extends keyof Invokes>(
  channel: C,
  fn: (
    event: IpcMainInvokeEvent,
    ...args: Parameters<Invokes[C]>
  ) => ReturnType<Invokes[C]> | Promise<ReturnType<Invokes[C]>>,
): void {
  ipcMain.handle(channel, (event, ...args) =>
    fn(event, ...(args as Parameters<Invokes[C]>)),
  );
}

export function send<E extends keyof Events>(
  to: WebContents,
  channel: E,
  payload: Events[E],
): void {
  if (!to.isDestroyed()) to.send(channel, payload);
}
