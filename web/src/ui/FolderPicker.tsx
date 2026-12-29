import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js'
import CornerLeftUp from 'lucide-solid/icons/corner-left-up'
import Folder from '~glyph/folder'
import { errorText } from '../lib/action'
import { closes } from '../lib/nav'
import { createKept } from '../lib/kept'
import { folders, tildePath } from '../lib/machines'
import type { Machine } from '../proto/Machine'
import { TOUCH } from './Composer'
import { Btn } from './controls'
import { givesFocusBack } from './focus'

export function FolderPicker(props: {
  machine?: Machine
  folder: string
  fallback: string
  pick: (path: string) => void
  close: () => void
}) {
  let input!: HTMLInputElement
  const before = props.folder
  const [looking, setLooking] = createSignal(before.trim())
  const machine = () => (props.machine?.status === 'connected' ? props.machine.id : undefined)
  const found = createKept(
    'folders',
    () => {
      const id = machine()
      return id ? { id, path: looking() } : undefined
    },
    (at) => folders(at.id, at.path),
  )
  const list = createMemo<ReturnType<typeof found.value>>((before) => found.value() ?? (found.error() ? undefined : before))
  let typed: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(typed))
  const type = (path: string) => {
    props.pick(path)
    clearTimeout(typed)
    typed = setTimeout(() => setLooking(path.trim()), 150)
  }
  const enter = (path: string) => {
    clearTimeout(typed)
    const short = tildePath(path, list()?.home)
    props.pick(short)
    setLooking(short)
  }
  closes(
    () => true,
    () => {
      props.pick(before)
      props.close()
    },
  )
  givesFocusBack()
  onMount(() => TOUCH || input.focus())
  const row = 'flex w-full items-center gap-2.5 px-3.5 py-1.5 text-left text-[13px] hover:bg-ink/[0.04] max-md:py-2.5'
  return (
    <div role="group" aria-label="Another folder" class="overflow-hidden rounded-xl border border-line bg-raised">
      <div class="flex items-center gap-2.5 border-b border-line py-1.5 pr-1.5 pl-3.5">
        <Folder size={14} class="shrink-0 text-mute" />
        <input
          data-ui="input"
          ref={input}
          aria-label="Folder path"
          class="h-8 min-w-0 flex-1 bg-transparent font-mono text-[12.5px] text-ink placeholder:text-faint max-md:h-10"
          placeholder={props.fallback}
          autocapitalize="off"
          autocomplete="off"
          spellcheck={false}
          value={props.folder}
          onInput={(e) => type(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.isComposing) return
            e.preventDefault()
            props.close()
          }}
        />
        <Btn small class="max-md:h-10" onClick={props.close}>
          Done
        </Btn>
      </div>
      <div class="h-48 overflow-y-auto py-1">
        <Show
          when={machine()}
          fallback={
            <p class="px-3.5 py-2 text-[12.5px] text-mute">
              Its folders can’t be listed until the machine is awake. You can still type a path.
            </p>
          }
        >
          <Show when={list() || !found.error()} fallback={<p class="px-3.5 py-2 text-[12.5px] text-bad">{errorText(found.error())}</p>}>
            <Show when={list()}>
              {(at) => (
                <>
                  <Show when={!at().exists}>
                    <p class="px-3.5 py-2 text-[12.5px] text-mute">No folder has this path yet, so the thread makes it.</p>
                  </Show>
                  <Show when={at().exists && at().parent}>
                    {(parent) => (
                      <button data-ui="button" type="button" class={`${row} text-mute`} onClick={() => enter(parent())}>
                        <CornerLeftUp size={14} class="shrink-0" />
                        <span class="truncate">
                          Up to <span class="font-mono text-[12.5px]">{tildePath(parent(), at().home)}</span>
                        </span>
                      </button>
                    )}
                  </Show>
                  <For each={at().entries}>
                    {(entry) => (
                      <button data-ui="button" type="button" class={row} onClick={() => enter(entry.path)}>
                        <Folder size={14} class="shrink-0 text-mute" />
                        <span class="truncate">{entry.name}</span>
                        <Show when={entry.git}>
                          <span class="ml-auto shrink-0 text-[12px] text-faint">git</span>
                        </Show>
                      </button>
                    )}
                  </For>
                </>
              )}
            </Show>
          </Show>
        </Show>
      </div>
    </div>
  )
}
