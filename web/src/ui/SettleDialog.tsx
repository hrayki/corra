import { Show, createEffect } from 'solid-js'
import { changeThread } from '../lib/changeThread'
import { toastHere } from '../lib/toast'
import { askedAt, closeSettle, settling } from '../lib/dialogs'
import { Btn } from './controls'
import { Dialog } from './Dialog'
import { from } from '../lib/spot'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'

export function SettleDialog() {
  let buttons: HTMLDivElement | undefined
  closes(settling, closeSettle, 'dialog')
  createEffect(() => {
    if (settling()) queueMicrotask(() => buttons?.querySelector<HTMLElement>('button:last-child')?.focus())
  })
  const settle = (id: string) => {
    closeSettle()
    const tell = from(askedAt(), toastHere)
    changeThread(id, { settled: true }).catch((e) => tell(errorText(e)))
  }
  return (
    <Show when={settling()}>
      {(s) => (
        <Dialog label="Settle this thread" role="alertdialog" at={askedAt()} close={closeSettle}>
          <div class="text-[14px] font-semibold">
            {s().working === 1 ? '1 sub-thread is still working' : `${s().working} sub-threads are still working`}
          </div>
          <p class="mt-1 text-[13px] text-mute">Stop {s().working === 1 ? 'it' : 'them'} and settle?</p>
          <div ref={buttons} class="mt-4 flex justify-end gap-2">
            <Btn kind="ghost" onClick={closeSettle}>
              Cancel
            </Btn>
            <Btn kind="primary" onClick={() => settle(s().thread.id)}>
              Stop and settle
            </Btn>
          </div>
        </Dialog>
      )}
    </Show>
  )
}
