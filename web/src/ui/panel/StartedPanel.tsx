import { For, Show } from 'solid-js'
import GitBranch from 'lucide-solid/icons/git-branch'
import Cloud from 'lucide-solid/icons/cloud'
import FolderOpen from 'lucide-solid/icons/folder-open'
import type { Thread } from '../../proto/Thread'
import { harnessOf, liveStatus, state } from '../../lib/state'
import { unread } from '../../lib/seen'
import { shownStatus, statusTone, statusWord, type Shown } from '../../lib/status'
import { nestedTally } from '../../lib/nested'
import { EFFORTS } from '../../lib/choices'
import { AgentIcon } from '../icons'
import { StatusMark } from '../status'
import { href } from '../../lib/route'

const shownOf = (t: Thread): Shown => shownStatus(liveStatus(t), unread(t), false)
const wordOf = (s: Shown) => (s === 'idle' ? 'Finished' : statusWord(s))

export function StartedPanel(props: { parent: string; threads: Thread[] }) {
  return (
    <div class="space-y-2 p-3">
      <p class="flex flex-wrap gap-x-1 px-1 text-[12.5px] text-mute">
        <span>Started from this thread</span>
        <For each={nestedTally(props.threads.map(shownOf))}>{(part) => <span class="whitespace-nowrap">· {part}</span>}</For>
      </p>
      <div class="overflow-hidden rounded-xl border border-line bg-raised">
        <For each={props.threads}>{(t) => <StartedRow t={t} parent={props.parent} />}</For>
      </div>
    </div>
  )
}

function StartedRow(props: { t: Thread; parent: string }) {
  const shown = () => shownOf(props.t)
  const harness = () =>
    [harnessOf(props.t.agent).name, props.t.settings.model, props.t.settings.effort && EFFORTS[props.t.settings.effort]]
      .filter(Boolean)
      .join(' · ')
  const machine = () => (props.t.machine ? state.machines[props.t.machine] : undefined)
  const shares = () => props.t.cwd === state.threads[props.parent]?.cwd && props.t.machine === state.threads[props.parent]?.machine
  return (
    <a
      href={href({ kind: 'thread', id: props.t.id })}
      data-ui="thread-row"
      class="flex min-w-0 flex-col gap-1 border-t border-line/60 px-3 py-2.5 first:border-t-0"
    >
      <span class="flex min-w-0 items-center gap-2">
        <span class="min-w-0 truncate text-[13.5px] font-medium text-ink">{props.t.title}</span>
        <span class="ml-auto inline-flex shrink-0 items-center gap-1 text-[12px]">
          <StatusMark status={shown()} class="-mx-[2px]" />
          <span class={`font-medium ${statusTone[shown()] || 'text-mute'}`}>{wordOf(shown())}</span>
        </span>
      </span>
      <span class="flex min-w-0 items-center gap-1.5 text-[12px] text-mute">
        <AgentIcon agent={props.t.agent} size={13} title={harnessOf(props.t.agent).name} />
        <span class="truncate">{harness()}</span>
      </span>
      <span class="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[12px] text-faint">
        <Show when={props.t.worktree}>
          {(w) => (
            <>
              <GitBranch size={12} class="shrink-0" />
              <span class="max-w-full truncate font-mono text-[11.5px]">{w().branch}</span>
              <span class="max-w-full truncate font-mono text-[11.5px]" title={w().path}>
                {w().path}
              </span>
            </>
          )}
        </Show>
        <Show when={!props.t.worktree && machine()?.ephemeral}>
          <Cloud size={12} class="shrink-0" />
          <span class="truncate">Fresh machine {machine()?.name}</span>
        </Show>
        <Show when={!props.t.worktree && !machine()?.ephemeral}>
          <FolderOpen size={12} class="shrink-0" />
          <Show when={!shares()} fallback={<span>This thread's folder</span>}>
            <span class="truncate font-mono text-[11.5px]" title={props.t.cwd}>
              {props.t.cwd}
            </span>
          </Show>
        </Show>
      </span>
    </a>
  )
}
