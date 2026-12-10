import { For, Show } from 'solid-js'
import GitBranch from 'lucide-solid/icons/git-branch'
import Cloud from 'lucide-solid/icons/cloud'
import FolderOpen from 'lucide-solid/icons/folder-open'
import type { Thread } from '../../proto/Thread'
import { harnessOf, liveStatus, state } from '../../lib/state'
import { unread } from '../../lib/seen'
import { shownStatus, statusTone, statusWord, type Shown } from '../../lib/status'
import { swarms, swarmTally } from '../../lib/swarm'
import { EFFORTS } from '../../lib/choices'
import { AgentIcon } from '../icons'
import { StatusMark } from '../status'
import { href } from '../../lib/route'

const shownOf = (t: Thread): Shown => shownStatus(liveStatus(t), unread(t), false)
const wordOf = (s: Shown) => (s === 'idle' ? 'Finished' : statusWord(s))

export function SwarmPanel(props: { workers: Thread[] }) {
  return (
    <div class="space-y-4 p-3">
      <For each={swarms(props.workers)}>
        {(s) => (
          <section>
            <div class="flex min-w-0 items-center gap-2 px-1 pb-2 text-[12.5px] text-mute">
              <span class="shrink-0 font-medium text-ink">Swarm</span>
              <span class="shrink-0 font-mono text-[11.5px]">{s.id}</span>
              <span class="min-w-0 truncate">{swarmTally(s.workers.map(shownOf))}</span>
              <Show when={s.finished}>
                <span class="ml-auto shrink-0 rounded-md bg-ink/[0.06] px-1.5 py-px text-[11.5px] text-mute">Finished</span>
              </Show>
            </div>
            <div class="overflow-hidden rounded-xl border border-line bg-raised">
              <For each={s.workers}>{(w) => <WorkerRow t={w} />}</For>
            </div>
          </section>
        )}
      </For>
    </div>
  )
}

function WorkerRow(props: { t: Thread }) {
  const w = () => props.t.worker!
  const shown = () => shownOf(props.t)
  const harness = () =>
    [harnessOf(props.t.agent).name, props.t.settings.model, props.t.settings.effort && EFFORTS[props.t.settings.effort]]
      .filter(Boolean)
      .join(' · ')
  const machine = () => (props.t.machine ? state.machines[props.t.machine]?.name : undefined)
  return (
    <a
      href={href({ kind: 'thread', id: props.t.id })}
      class="flex min-w-0 flex-col gap-1 border-t border-line/60 px-3 py-2.5 first:border-t-0 hover:bg-ink/[0.03]"
    >
      <span class="flex min-w-0 items-center gap-2">
        <span class="shrink-0 text-[13.5px] font-medium text-ink">{w().role}</span>
        <span class="min-w-0 truncate text-[13px] text-mute">{props.t.title}</span>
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
        <Show when={w().workspace === 'worktree'}>
          <GitBranch size={12} class="shrink-0" />
          <span class="max-w-full truncate font-mono text-[11.5px]">{w().branch ?? 'branch deleted'}</span>
          <span class="max-w-full truncate font-mono text-[11.5px]" title={w().worktree}>
            {w().worktree ?? 'worktree removed'}
          </span>
        </Show>
        <Show when={w().workspace === 'fresh'}>
          <Cloud size={12} class="shrink-0" />
          <span class="truncate">{machine() ? `Fresh machine ${machine()}` : 'Fresh machine'}</span>
        </Show>
        <Show when={w().workspace === 'inherit'}>
          <FolderOpen size={12} class="shrink-0" />
          <span class="truncate">Shares this thread's folder</span>
        </Show>
      </span>
    </a>
  )
}
