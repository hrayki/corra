import { Show, createEffect } from 'solid-js'
import { Portal } from 'solid-js/web'
import { call } from '../lib/transport'
import { pushToast } from '../lib/toast'
import { setSettling, settling } from '../lib/dialogs'
import { Btn } from './controls'
import { modal } from './modal'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'

export function SettleDialog() {
  const close = () => setSettling(null)
  let buttons: HTMLDivElement | undefined
  closes(settling, close, 'dialog')
  createEffect(() => {
    if (settling()) queueMicrotask(() => buttons?.querySelector<HTMLElement>('button:last-child')?.focus())
  })
  const settle = (id: string) => {
    close()
    call({ op: 'update_thread', thread: id, settled: true }).catch((e) => pushToast(errorText(e)))
  }
  return (
    <Show when={settling()}>
      {(s) => (
        <Portal>
          <div class="fixed inset-0 z-50 flex items-center justify-center bg-scrim p-4 backdrop-blur-[1px]" onClick={close}>
            <div
              ref={modal}
              role="alertdialog"
              aria-label="Settle this thread"
              data-ui="dialog"
              class="w-full max-w-sm rounded-2xl border border-line p-4 shadow-[var(--shadow)]"
              onClick={(e) => e.stopPropagation()}
            >
              <div class="text-[14px] font-semibold">
                {s().working === 1 ? '1 sub-thread is still working' : `${s().working} sub-threads are still working`}
              </div>
              <p class="mt-1 text-[13px] text-mute">Stop {s().working === 1 ? 'it' : 'them'} and settle?</p>
              <div ref={buttons} class="mt-4 flex justify-end gap-2">
                <Btn kind="ghost" onClick={close}>
                  Cancel
                </Btn>
                <Btn kind="primary" onClick={() => settle(s().thread.id)}>
                  Stop and settle
                </Btn>
              </div>
            </div>
          </div>
        </Portal>
      )}
    </Show>
  )
}
