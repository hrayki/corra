import { For, Show, createMemo, type Accessor } from 'solid-js'
import GitBranch from '~glyph/git-branch'
import Cloud from '~glyph/cloud'
import FolderOpen from '~glyph/folder-open'
import type { Thread } from '../../proto/Thread'
import { harnessOf, liveStatus, state, threadWord } from '../../lib/state'
import { unread } from '../../lib/seen'
import { shownStatus, type Shown } from '../../lib/status'
import { nestedTally } from '../../lib/nested'
import { EFFORTS, modelLabel, offered } from '../../lib/choices'
import { AgentMark, Doing } from '../agentmark'
import { VirtualList } from '../VirtualList'
import { href } from '../../lib/route'

const shownOf = (t: Thread): Shown => shownStatus(liveStatus(t), unread(t), false, !!t.settled_at)
const wordOf = (t: Thread, s: Shown) => (s === 'idle' && !t.settled_at ? 'Finished' : threadWord(t, s, { settled: !!t.settled_at }))

export function StartedPanel(props: { parent: string; threads: Thread[] }) {
  const byId = createMemo(() => new Map(props.threads.map((t) => [t.id, t])))
  const keys = createMemo(() => props.threads.map((t) => t.id))
  const tally = createMemo(() => nestedTally(props.threads.map(shownOf)))
  const render = (key: string) => <StartedRow id={key} parent={props.parent} byId={byId} separator={() => keys()[0] !== key} />
  return (
    <div class="flex h-full min-h-0 flex-col gap-2 p-3">
      <p class="flex shrink-0 flex-wrap gap-x-1 px-1 text-[12.5px] text-mute">
        <span>Started from this thread</span>
        <For each={tally()}>{(part) => <span class="whitespace-nowrap">· {part}</span>}</For>
      </p>
      <div class="min-h-0 flex-1 overflow-hidden rounded-xl border border-line bg-raised">
        <VirtualList
          keys={keys()}
          height={(key, index) => (byId().get(key)?.worktree ? 83.5 : 84.25) + (index === 0 ? 0 : 1)}
          class="h-full overflow-y-auto"
          render={render}
        />
      </div>
    </div>
  )
}

function StartedRow(props: { id: string; parent: string; byId: Accessor<Map<string, Thread>>; separator: () => boolean }) {
  const t = () => props.byId().get(props.id)!
  const shown = () => shownOf(t())
  const harness = () => {
    const effort = t().settings.effort
    return [
      harnessOf(t().agent).name,
      modelLabel(t().settings.model, offered(state.choices, t().agent, machine()).models),
      effort && EFFORTS[effort],
    ]
      .filter(Boolean)
      .join(' · ')
  }
  const machine = () => (t().machine ? state.machines[t().machine!] : undefined)
  const shares = () => t().cwd === state.threads[props.parent]?.cwd && t().machine === state.threads[props.parent]?.machine
  return (
    <a
      href={href({ kind: 'thread', id: props.id })}
      data-ui="thread-row"
      class="flex min-w-0 flex-col gap-1 px-3 py-2.5"
      classList={{ 'border-t border-line/60': props.separator() }}
    >
      <span class="flex min-w-0 items-center gap-2.5">
        <AgentMark agent={t().agent} status={shown()} size={26} />
        <span class="min-w-0 flex-1">
          <span class="flex min-w-0 items-center gap-2">
            <span class="min-w-0 truncate text-[13.5px] font-medium text-ink">{t().title}</span>
            <span class="ml-auto flex max-w-1/2 shrink-0 text-[12px] text-mute">
              <Show when={shown() !== 'idle'} fallback={<span class="font-medium">{wordOf(t(), shown())}</span>}>
                <Doing thread={t()} status={shown()} />
              </Show>
            </span>
          </span>
          <span class="block truncate text-[12px] text-mute">{harness()}</span>
        </span>
      </span>
      <span class="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[12px] text-faint">
        <Show when={t().worktree}>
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
        <Show when={!t().worktree && machine()?.ephemeral}>
          <Cloud size={12} class="shrink-0" />
          <span class="truncate">Fresh machine {machine()?.name}</span>
        </Show>
        <Show when={!t().worktree && !machine()?.ephemeral}>
          <FolderOpen size={12} class="shrink-0" />
          <Show when={!shares()} fallback={<span>This thread's folder</span>}>
            <span class="truncate font-mono text-[11.5px]" title={t().cwd}>
              {t().cwd}
            </span>
          </Show>
        </Show>
      </span>
    </a>
  )
}
