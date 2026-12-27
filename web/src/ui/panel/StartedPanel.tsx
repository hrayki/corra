import { For, Show, createMemo, createSignal } from 'solid-js'
import type { Thread } from '../../proto/Thread'
import { dayKey, dayLabel } from '../../lib/format'
import { learnReplies, replyOf } from '../../lib/lastReplies'
import { liveOf } from '../../lib/lists'
import { groupsOf, groupsWith } from '../../lib/nested'
import { needsYou, working } from '../../lib/status'
import { modelLabel, offered } from '../../lib/choices'
import { href } from '../../lib/route'
import { harnessOf, state } from '../../lib/state'
import { AgentMark, Doing } from '../agentmark'

const FEW = 3
const WHOLE = 6
const NOW = 'now'

type Day = { key: string; label: string; groups: Thread[][] }

export function StartedPanel(props: { threads: Thread[] }) {
  const now = createMemo<string[]>((was) => {
    const group = groupsWith((s) => working(s) || (needsYou(s) && s !== 'error'), props.threads, liveOf)
    const ids = group.map((t) => t.id)
    if (was) return [...ids.filter((id) => !was.includes(id)), ...was]
    const open = new Set(group.filter((t) => liveOf(t) !== 'idle').map((t) => t.id))
    return [...ids.filter((id) => open.has(id)), ...ids.filter((id) => !open.has(id))]
  })
  const byId = createMemo(() => new Map(props.threads.map((t) => [t.id, t])))
  const days = createMemo(() => {
    const top = new Set(now())
    const out: Day[] = []
    for (const group of groupsOf(props.threads.filter((t) => !top.has(t.id))).sort((a, b) => b[0].created_at - a[0].created_at)) {
      const key = dayKey(group[0].created_at)
      if (out.at(-1)?.key === key) out.at(-1)!.groups.push(group)
      else out.push({ key, label: dayLabel(group[0].created_at), groups: [group] })
    }
    const live = now().flatMap((id) => byId().get(id) ?? [])
    return live.length ? [{ key: NOW, label: 'Now', groups: [live] }, ...out] : out
  })
  const keys = createMemo(() => days().map((d) => d.key))
  return (
    <div class="@container/list relative h-full overflow-y-auto px-3 pb-6">
      <For each={keys()}>
        {(key) => {
          const day = () => days().find((d) => d.key === key)
          const groups = createMemo(() => day()?.groups.map((g) => (key === NOW ? NOW : g[0].id)) ?? [])
          return (
            <section>
              <h2 class="sticky top-0 z-10 bg-bg px-3 pt-4 pb-2 text-[12.5px] font-semibold text-mute">{day()?.label}</h2>
              <div class="space-y-2">
                <For each={groups()}>{(_, i) => <Together threads={day()?.groups[i()] ?? []} whole={key === NOW} />}</For>
              </div>
            </section>
          )
        }}
      </For>
    </div>
  )
}

function Together(props: { threads: Thread[]; whole: boolean }) {
  const [all, setAll] = createSignal(false)
  const cut = () => !props.whole && !all() && props.threads.length > WHOLE
  const listed = createMemo(() => (cut() ? props.threads.slice(0, FEW) : props.threads))
  learnReplies(listed)
  return (
    <div class="overflow-hidden rounded-xl border border-line bg-raised">
      <For each={listed()}>{(t) => <StartedRow t={t} />}</For>
      <Show when={cut()}>
        <button
          data-ui="button"
          type="button"
          class="flex h-9 w-full items-center border-t border-line/60 pl-[46px] text-[12.5px] font-medium text-mute hover:text-ink max-md:h-11"
          onClick={() => setAll(true)}
        >
          {props.threads.length - FEW} more started with these
        </button>
      </Show>
    </div>
  )
}

function StartedRow(props: { t: Thread }) {
  const status = () => liveOf(props.t)
  const machine = () => (props.t.machine ? state.machines[props.t.machine] : undefined)
  const model = () => modelLabel(props.t.settings.model, offered(state.choices, props.t.agent, machine()).models)
  return (
    <a
      href={href({ kind: 'thread', id: props.t.id })}
      data-ui="thread-row"
      class="flex min-w-0 items-start gap-2.5 border-line/60 px-3 py-2.5 [&+&]:border-t"
    >
      <AgentMark agent={props.t.agent} status={status()} size={24} class="mt-0.5" />
      <span class="sr-only">{harnessOf(props.t.agent).name}</span>
      <span class="min-w-0 flex-1">
        <span class="flex items-baseline gap-3">
          <span class="line-clamp-2 min-w-0 flex-1 text-[13.5px] leading-5 font-medium text-ink">{props.t.title}</span>
          <span class="max-w-1/3 shrink-0 truncate text-[12px] text-faint @max-[440px]/list:hidden">{model()}</span>
        </span>
        <span class="mt-0.5 flex min-h-[38px] min-w-0 items-start text-[12.5px] leading-[19px] text-mute">
          <Show
            when={status() !== 'idle'}
            fallback={
              <span class="line-clamp-2 wrap-anywhere">{replyOf(props.t)?.text || (replyOf(props.t) && 'Ended without an answer')}</span>
            }
          >
            <Doing thread={props.t} status={status()} />
          </Show>
        </span>
      </span>
    </a>
  )
}
