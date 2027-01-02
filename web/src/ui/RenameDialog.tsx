import { Show, createEffect, createSignal } from 'solid-js'
import { changeThread } from '../lib/changeThread'
import { toastHere } from '../lib/toast'
import { askedAt, closeRename, renaming } from '../lib/dialogs'
import { Btn, inputClass } from './controls'
import { Dialog } from './Dialog'
import { from } from '../lib/spot'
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
    const tell = from(askedAt(), toastHere)
    if (next !== t.title) changeThread(t.id, { title: next }).catch((e) => tell(errorText(e)))
  }

  return (
    <Show when={renaming()}>
      <Dialog label="Rename thread" at={askedAt()} close={closeRename}>
        <form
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
      </Dialog>
    </Show>
  )
}
