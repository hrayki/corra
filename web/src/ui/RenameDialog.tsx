import { Show, createEffect, createSignal } from 'solid-js'
import { Portal } from 'solid-js/web'
import { changeThread } from '../lib/changeThread'
import { pushToast } from '../lib/toast'
import { closeRename, renaming } from '../lib/dialogs'
import { Btn, inputClass } from './controls'
import { modal } from './modal'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'

export function RenameDialog() {
  const [title, setTitle] = createSignal('')
  let inputRef: HTMLInputElement | undefined

  createEffect(() => {
    const t = renaming()
    if (!t) return
    setTitle(t.title)
    queueMicrotask(() => {
      inputRef?.focus()
      inputRef?.select()
    })
  })
  closes(renaming, closeRename, 'dialog')

  const save = () => {
    const t = renaming()
    const next = title().trim()
    if (!t || !next) return
    closeRename()
    if (next !== t.title) changeThread(t.id, { title: next }).catch((e) => pushToast(errorText(e)))
  }

  return (
    <Show when={renaming()}>
      <Portal>
        <div class="fixed inset-0 z-50 flex items-center justify-center bg-scrim p-4 backdrop-blur-[1px]" onClick={closeRename}>
          <form
            ref={modal}
            role="dialog"
            aria-label="Rename thread"
            data-ui="dialog"
            class="w-full max-w-sm rounded-2xl border border-line p-4 shadow-[var(--shadow)]"
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault()
              save()
            }}
          >
            <div class="text-[14px] font-semibold">Rename thread</div>
            <input
              data-ui="input"
              ref={inputRef}
              class={`${inputClass} mt-3 w-full`}
              aria-label="Thread title"
              placeholder="Thread title"
              value={title()}
              onInput={(e) => setTitle(e.currentTarget.value)}
            />
            <div class="mt-4 flex justify-end gap-2">
              <Btn kind="ghost" onClick={closeRename}>
                Cancel
              </Btn>
              <Btn kind="primary" type="submit" disabled={!title().trim()}>
                Save
              </Btn>
            </div>
          </form>
        </div>
      </Portal>
    </Show>
  )
}
