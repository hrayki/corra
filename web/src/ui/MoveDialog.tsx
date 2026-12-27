import { For, Show, createEffect, createResource, createSignal, on } from 'solid-js'
import { Portal } from 'solid-js/web'
import { errorText } from '../lib/action'
import { paired, providerLabel } from '../lib/catalog'
import { moving, setMoving } from '../lib/dialogs'
import { projectMachine } from '../lib/machines'
import { closes } from '../lib/nav'
import { state } from '../lib/state'
import { pushToast } from '../lib/toast'
import { call } from '../lib/transport'
import type { Project } from '../proto/Project'
import { Btn } from './controls'
import { ProjectIcon } from './icons'
import { modal } from './modal'

const runsOn = (p: Project) => (paired(p.provider) ? projectMachine(p)?.name : undefined) ?? providerLabel(p.provider)

export function MoveDialog() {
  const [alike] = createResource(moving, (t) => call({ op: 'threads_alike', thread: t.id }).catch(() => null))
  const [together, setTogether] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  let list: HTMLDivElement | undefined
  const close = () => setMoving(null)
  closes(moving, close, 'dialog')
  createEffect(
    on(moving, (t) => {
      setTogether(false)
      setError('')
      if (t) queueMicrotask(() => list?.querySelector('button')?.focus())
    }),
  )
  const projects = () =>
    Object.values(state.projects)
      .filter((p) => p.id !== moving()?.project)
      .sort((a, b) => a.name.localeCompare(b.name))
  const move = async (p: Project) => {
    const t = moving()
    if (!t || busy()) return
    setBusy(true)
    setError('')
    try {
      const done = await call({ op: 'move_thread', thread: t.id, project: p.id, alike: together() })
      close()
      const what = done.moved === 1 ? 'Moved' : `Moved ${done.moved} threads`
      if (done.stayed) pushToast(`${what} to ${p.name}. ${done.stayed} stayed: ${done.why}`)
      else pushToast(`${what} to ${p.name}.`, 'info')
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Show when={moving()}>
      {(t) => (
        <Portal>
          <div class="fixed inset-0 z-50 flex items-center justify-center bg-scrim p-4 backdrop-blur-[1px]" onClick={close}>
            <div
              ref={modal}
              role="dialog"
              aria-label="Move to a project"
              data-ui="dialog"
              class="flex max-h-full w-full max-w-sm flex-col rounded-2xl border border-line p-4 shadow-[var(--shadow)]"
              onClick={(e) => e.stopPropagation()}
            >
              <div class="text-[14px] font-semibold">Move to project</div>
              <p class="mt-1 truncate text-[13px] text-mute">{t().title}</p>
              <Show when={alike()}>
                {(a) => (
                  <label class="mt-3 flex items-center gap-2.5 text-[13px] max-md:min-h-10">
                    <input
                      type="checkbox"
                      class="size-4 shrink-0 accent-[var(--accent)]"
                      checked={together()}
                      onChange={(e) => setTogether(e.currentTarget.checked)}
                    />
                    <span>
                      Move the {a().others === 1 ? 'other thread' : `other ${a().others} threads`} from {a().repo} too
                    </span>
                  </label>
                )}
              </Show>
              <div ref={list} class="-mx-2 mt-3 min-h-0 overflow-y-auto">
                <For each={projects()}>
                  {(p) => (
                    <button
                      data-ui="button"
                      type="button"
                      disabled={busy()}
                      class="flex h-10 w-full items-center gap-2.5 rounded-lg px-2 text-left text-[13.5px] hover:bg-ink/5 disabled:opacity-50 max-md:h-11"
                      onClick={() => void move(p)}
                    >
                      <ProjectIcon project={p} size={18} />
                      <span class="min-w-0 flex-1 truncate">{p.name}</span>
                      <span class="shrink-0 text-[12.5px] text-mute">runs on {runsOn(p)}</span>
                    </button>
                  )}
                </For>
              </div>
              <Show when={error()}>
                <p class="mt-3 text-[12.5px] text-bad">{error()}</p>
              </Show>
              <div class="mt-4 flex justify-end">
                <Btn kind="ghost" onClick={close}>
                  Cancel
                </Btn>
              </div>
            </div>
          </div>
        </Portal>
      )}
    </Show>
  )
}
