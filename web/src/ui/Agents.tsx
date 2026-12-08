import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup } from 'solid-js'
import Hourglass from 'lucide-solid/icons/hourglass'
import type { BackgroundWork } from '../proto/BackgroundWork'
import Bot from 'lucide-solid/icons/bot'
import SquareTerminal from 'lucide-solid/icons/square-terminal'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import MessagesSquare from 'lucide-solid/icons/messages-square'
import { call, liveStatus, state, threadHarness } from '../lib/store'
import { setPanel } from '../lib/panel'
import { ago, duration, tokens } from '../lib/format'
import { EFFORTS, modelLabel } from '../lib/choices'
import { agentInfo, findCall, isAgentCall, isAgentStep, kidsOf, runningWork, startedThread, type AgentInfo } from '../lib/agents'
import type { Entry, ItemView, TurnView } from '../lib/timeline'
import { toolSummary } from './tools'
import { TurnBlock } from './Timeline'
import { Btn, StatusMark, statusWord } from './bits'

function useLiveClock(active: () => boolean) {
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    if (!active()) return
    setNow(Date.now())
    const id = window.setInterval(() => setNow(Date.now()), 1000)
    onCleanup(() => clearInterval(id))
  })
  return now
}

function lastStep(it: ItemView | undefined, cwd?: string): string {
  if (!it) return ''
  const b = it.body
  if (b.type === 'tool_call') {
    const s = toolSummary(b.name, b.input, it.liveInput, cwd)
    return [s.verb, s.detail].filter(Boolean).join(' ')
  }
  if (b.type === 'agent_message') return (it.live ?? b.text).trim().split('\n')[0]
  if (b.type === 'task_result') return b.text.trim().split('\n')[0]
  if (b.type === 'reasoning') return 'Thinking'
  return ''
}

function stateLine(a: AgentInfo, now: number): string {
  const took = a.state !== 'running' && a.took ? duration(a.took) : a.started ? duration((a.ended ?? now) - a.started) : ''
  switch (a.state) {
    case 'running':
      return took ? `Working ${took}` : 'Working'
    case 'done':
      return took ? `Done in ${took}` : 'Done'
    case 'failed':
      return took ? `Failed after ${took}` : 'Failed'
    case 'stopped':
      return took ? `Stopped after ${took}` : 'Stopped'
  }
}

function stats(a: AgentInfo): string[] {
  return [a.tools ? `${a.tools} ${a.tools === 1 ? 'tool' : 'tools'}` : '', a.tokens ? `${tokens(a.tokens)} tokens` : ''].filter(Boolean)
}

function who(a: AgentInfo, thread?: string, effort = false): string {
  const model = modelLabel(a.model, thread ? state.views[thread]?.models : undefined)
  const e = effort && a.effort ? (EFFORTS[a.effort] ?? a.effort) : ''
  return [a.kind, [model, e].filter(Boolean).join(' ')].filter(Boolean).join(' · ')
}

function Face(props: { agent: boolean; size?: 'sm' | 'lg' }) {
  return (
    <span
      class="flex shrink-0 items-center justify-center rounded-full"
      classList={{
        'size-6': props.size !== 'lg',
        'size-8': props.size === 'lg',
        'bg-accent/10 text-accent': props.agent,
        'bg-ink/[0.05] text-mute': !props.agent,
      }}
    >
      {props.agent ? <Bot size={props.size === 'lg' ? 16 : 13} /> : <SquareTerminal size={props.size === 'lg' ? 16 : 13} />}
    </span>
  )
}

export function AgentRow(props: { thread?: string; item: ItemView; kids?: Map<string, ItemView[]>; cwd?: string }) {
  const base = createMemo(() =>
    agentInfo(props.item, props.kids?.get(props.item.id) ?? [], props.thread ? state.live[props.thread]?.agents : undefined, Date.now()),
  )
  const now = useLiveClock(() => base().state === 'running')
  const a = createMemo(() =>
    agentInfo(props.item, props.kids?.get(props.item.id) ?? [], props.thread ? state.live[props.thread]?.agents : undefined, now()),
  )
  const detail = () => (a().state === 'running' ? lastStep(a().latest, props.cwd) : (a().result ?? '').trim().split('\n')[0])
  return (
    <button
      class="group flex w-full items-start gap-2.5 text-left"
      onClick={() => setPanel({ kind: 'agent', tool: props.item.id })}
      title="Open this agent"
    >
      <Face agent />
      <span class="min-w-0 flex-1 leading-[1.45]">
        <span class="flex items-baseline gap-2 text-[13px]">
          <span class="min-w-0 truncate font-medium text-ink">{a().description}</span>
          <Show when={who(a(), props.thread)}>
            <span class="min-w-0 shrink-[100] truncate text-[12px] text-faint">{who(a(), props.thread)}</span>
          </Show>
        </span>
        <span class="flex items-baseline gap-1.5 text-[12.5px] text-mute">
          <Show when={a().state === 'running'}>
            <span class="size-1.5 shrink-0 translate-y-[-1px] self-center rounded-full bg-accent pulse" />
          </Show>
          <span class="num shrink-0" classList={{ 'text-bad': a().state === 'failed' }}>
            {[stateLine(a(), now()), ...stats(a())].join(' · ')}
          </span>
          <Show when={detail()}>
            <span class="min-w-0 truncate text-faint">· {detail()}</span>
          </Show>
        </span>
      </span>
      <ChevronRight size={14} class="mt-1 shrink-0 text-faint transition-colors duration-100 group-hover:text-ink" />
    </button>
  )
}

export function AgentPanel(props: { thread: string; tool: string; cwd?: string }) {
  const found = createMemo(() => findCall(state.views[props.thread], props.tool))
  const kids = createMemo(() => (found() ? kidsOf(found()!.turn) : new Map<string, ItemView[]>()))
  const base = createMemo(() =>
    found() ? agentInfo(found()!.item, kids().get(props.tool) ?? [], state.live[props.thread]?.agents, Date.now()) : undefined,
  )
  const now = useLiveClock(() => base()?.state === 'running')
  const a = createMemo(() =>
    found() ? agentInfo(found()!.item, kids().get(props.tool) ?? [], state.live[props.thread]?.agents, now()) : undefined,
  )
  const steps = () => (kids().get(props.tool) ?? []).filter(isAgentStep)
  const wrapped = new WeakMap<ItemView, Entry>()
  const entryOf = (it: ItemView) => {
    let e = wrapped.get(it)
    if (!e) {
      e = { type: 'item', item: it }
      wrapped.set(it, e)
    }
    return e
  }
  const result = createMemo(() => {
    const b = base()
    const last = steps().at(-1)
    if (!b?.result || b.state === 'running' || last?.body.type === 'agent_message') return undefined
    return b.result
  })
  const resultEntry = createMemo<Entry | undefined>(() => {
    const text = result()
    return text ? { type: 'item', item: { id: `${props.tool}:result`, body: { type: 'agent_message', text }, done: true } } : undefined
  })
  const turn = createMemo<TurnView | undefined>(() => {
    const b = base()
    if (!b) return undefined
    const entries = steps().map(entryOf)
    const r = resultEntry()
    if (r) entries.push(r)
    return {
      id: props.tool,
      input: b.prompt ? [{ type: 'text', text: b.prompt }] : [],
      settings: {},
      started: b.started ?? 0,
      ended: b.state === 'running' ? undefined : b.took && b.started ? b.started + b.took : b.ended,
      outcome: b.state === 'running' ? undefined : b.state === 'done' ? 'completed' : b.state === 'failed' ? 'failed' : 'interrupted',
      entries,
      after: [],
    }
  })
  const [stopping, setStopping] = createSignal(false)
  const stop = () => {
    setStopping(true)
    void call({ op: 'stop_agent', thread: props.thread, tool: props.tool }).catch(() => setStopping(false))
  }
  return (
    <Show
      when={a()}
      fallback={<div class="px-4 py-6 text-[13px] text-mute">This agent isn't loaded. Scroll up in the thread to load its turn.</div>}
    >
      {(info) => (
        <div class="space-y-6 px-4 py-5">
          <div class="flex items-start gap-3">
            <Face agent size="lg" />
            <div class="min-w-0 flex-1">
              <div class="text-[15px] leading-snug font-medium text-balance">{info().description}</div>
              <div class="mt-0.5 flex items-center gap-1.5 text-[12.5px] text-mute">
                <Show when={info().state === 'running'}>
                  <span class="size-1.5 shrink-0 rounded-full bg-accent pulse" />
                </Show>
                <span class="num" classList={{ 'text-bad': info().state === 'failed' }}>
                  {[
                    who(info(), props.thread, true),
                    info().background ? 'in the background' : '',
                    stateLine(info(), now()),
                    ...stats(info()),
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </span>
              </div>
            </div>
            <Show when={info().state === 'running' && threadHarness(props.thread).supports_stop_task}>
              <Btn small kind="danger" disabled={stopping()} onClick={stop}>
                {stopping() ? 'Stopping…' : 'Stop'}
              </Btn>
            </Show>
          </div>
          <Show when={turn()}>
            {(t) => (
              <TurnBlock
                thread={props.thread}
                turn={t()}
                last={info().state === 'running'}
                root={props.tool}
                kids={kids()}
                cwd={props.cwd}
                readonly
              />
            )}
          </Show>
        </div>
      )}
    </Show>
  )
}

export function RunningTasks(props: { thread: string; cwd?: string }) {
  const rows = createMemo(() =>
    (runningWork(state.live[props.thread]) ?? []).flatMap((w) => {
      const f = findCall(state.views[props.thread], w.id)
      if (f?.item.parent) return []
      return [{ work: w, found: f, kids: f ? kidsOf(f.turn) : undefined }]
    }),
  )
  const stoppable = () => threadHarness(props.thread).supports_stop_task
  return (
    <Show when={rows().length > 0}>
      <div class="space-y-3 pb-4">
        <div class="text-[12px] text-faint">In the background</div>
        <For each={rows()}>
          {(r) => (
            <div class="flex items-center gap-2">
              <div class="min-w-0 flex-1">
                <Switch fallback={<WorkRow work={r.work} />}>
                  <Match when={r.work.kind === 'wait'}>
                    <WaitRow work={r.work} />
                  </Match>
                  <Match when={r.found && isAgentCall(r.found.item) && r.found}>
                    {(f) => <AgentRow thread={props.thread} item={f().item} kids={r.kids} cwd={props.cwd} />}
                  </Match>
                  <Match when={r.found}>{(f) => <CommandRow item={f().item} cwd={props.cwd} />}</Match>
                </Switch>
              </div>
              <Show when={stoppable() && r.work.kind !== 'wait'}>
                <Btn
                  small
                  kind="ghost"
                  onClick={() => void call({ op: 'stop_agent', thread: props.thread, tool: r.work.id }).catch(() => {})}
                >
                  Stop
                </Btn>
              </Show>
            </div>
          )}
        </For>
      </div>
    </Show>
  )
}

function WaitRow(props: { work: BackgroundWork }) {
  const now = useLiveClock(() => true)
  const left = () => (props.work.until ? Math.max(0, props.work.until - now()) : undefined)
  return (
    <div class="flex items-start gap-2.5">
      <span class="flex size-6 shrink-0 items-center justify-center rounded-full bg-ink/[0.05] text-mute">
        <Hourglass size={13} />
      </span>
      <span class="min-w-0 flex-1 leading-[1.45]">
        <span class="block truncate text-[13px] font-medium text-ink">{props.work.label || 'Waiting to continue'}</span>
        <span class="flex items-center gap-1.5 text-[12.5px] text-mute">
          <span class="size-1.5 shrink-0 rounded-full bg-faint pulse" />
          <span class="num">{left() !== undefined ? `Waiting… continues in ${duration(left()!)}` : 'Waiting…'}</span>
        </span>
      </span>
    </div>
  )
}

function WorkRow(props: { work: BackgroundWork }) {
  const now = useLiveClock(() => true)
  return (
    <div class="flex items-start gap-2.5">
      <Face agent={props.work.kind === 'agent'} />
      <span class="min-w-0 flex-1 leading-[1.45]">
        <span class="block truncate text-[13px] font-medium text-ink">
          {props.work.label || (props.work.kind === 'agent' ? 'Agent' : 'Command')}
        </span>
        <span class="flex items-center gap-1.5 text-[12.5px] text-mute">
          <span class="size-1.5 shrink-0 rounded-full bg-accent pulse" />
          <span class="num">{props.work.since ? `Running ${duration(now() - props.work.since)}` : 'Running'}</span>
        </span>
      </span>
    </div>
  )
}

function CommandRow(props: { item: ItemView; cwd?: string }) {
  const b = () => props.item.body as Extract<ItemView['body'], { type: 'tool_call' }>
  const s = () => toolSummary(b().name, b().input, undefined, props.cwd)
  const now = useLiveClock(() => true)
  return (
    <div class="flex items-start gap-2.5">
      <Face agent={false} />
      <span class="min-w-0 flex-1 leading-[1.45]">
        <span class="block truncate text-[13px] font-medium text-ink">{s().detail}</span>
        <span class="flex items-center gap-1.5 text-[12.5px] text-mute">
          <span class="size-1.5 shrink-0 rounded-full bg-accent pulse" />
          <span class="num">{props.item.at ? `Running ${duration(now() - props.item.at)}` : 'Running'}</span>
        </span>
      </span>
    </div>
  )
}

export function ThreadRow(props: { item: ItemView }) {
  const id = () => startedThread(props.item) ?? ''
  const t = () => state.threads[id()]
  const asked = () => {
    const b = props.item.body as Extract<ItemView['body'], { type: 'tool_call' }>
    const i = b.input as Record<string, unknown> | null
    return String(i?.prompt ?? '').split('\n')[0]
  }
  return (
    <a href={`#/t/${id()}`} class="group flex w-full items-start gap-2.5 text-left" title="Open this thread">
      <span class="flex size-6 shrink-0 items-center justify-center rounded-full bg-ink/[0.05] text-mute">
        <MessagesSquare size={13} />
      </span>
      <span class="min-w-0 flex-1 leading-[1.45]">
        <span class="flex items-baseline gap-2 text-[13px]">
          <span class="min-w-0 truncate font-medium text-ink">{t()?.title ?? asked()}</span>
          <span class="shrink-0 text-[12px] text-faint">thread</span>
        </span>
        <span class="flex items-center gap-1.5 text-[12.5px] text-mute">
          <Show when={t()} fallback={<span>Not on this hub any more</span>}>
            {(th) => (
              <>
                <StatusMark status={liveStatus(th())} />
                <span class="num">{statusWord[liveStatus(th())] || `Updated ${ago(th().updated_at)}`}</span>
              </>
            )}
          </Show>
        </span>
      </span>
      <ChevronRight size={14} class="mt-1 shrink-0 text-faint transition-colors duration-100 group-hover:text-ink" />
    </a>
  )
}
