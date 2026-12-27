import { Show, createEffect, createSignal } from 'solid-js'
import { Portal } from 'solid-js/web'
import { call } from '../lib/transport'
import { pushToast } from '../lib/toast'
import { closeRename, renaming } from '../lib/dialogs'
import { Btn, inputClass } from './controls'
import { modal } from './modal'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'

export function RenameDialog() {
  const [title, setTitle] = createSignal('')
  const [saving, setSaving] = createSignal(false)
  let inputRef: HTMLInputElement | undefined

  createEffect(() => {
    const t = renaming()
    if (!t) return
    setTitle(t.title)
    setSaving(false)
    queueMicrotask(() => {
      inputRef?.focus()
      inputRef?.select()
    })
  })
  closes(renaming, closeRename, 'dialog')

  const save = async () => {
    const t = renaming()
    const next = title().trim()
    if (!t || !next || saving()) return
    setSaving(true)
    try {
      await call({ op: 'update_thread', thread: t.id, title: next })
      closeRename()
    } catch (e) {
      pushToast(errorText(e))
      setSaving(false)
    }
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
              void save()
            }}
          >
            <div class="text-[14px] font-semibold">Rename thread</div>
            <input
              data-ui="input"
              ref={inputRef}
              class={`${inputClass} mt-3 w-full`}
              placeholder="Thread title"
              value={title()}
              onInput={(e) => setTitle(e.currentTarget.value)}
            />
            <div class="mt-4 flex justify-end gap-2">
              <Btn kind="ghost" disabled={saving()} onClick={closeRename}>
                Cancel
              </Btn>
              <Btn kind="primary" type="submit" disabled={!title().trim() || saving()}>
                {saving() ? 'Saving…' : 'Save'}
              </Btn>
            </div>
          </form>
        </div>
      </Portal>
    </Show>
  )
}
