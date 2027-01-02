import { Show, createMemo, createSignal } from 'solid-js'
import { call } from '../../lib/transport'
import { state, threadHarness } from '../../lib/state'
import { agentInfo, findCall, isAgentStep, kidsOf } from '../../lib/agents'
import type { Entry, ItemView, TurnView } from '../../lib/timeline'
import { TurnBlock } from '../Timeline'
import { Face, stateLine, stats, useLiveClock, who } from '../Agents'
import { Btn } from '../controls'
import { errorText } from '../../lib/action'
import { toastHere } from '../../lib/toast'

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
    if (!b?.result || b.state === 'running' || b.state === 'failed' || last?.body.type === 'agent_message') return undefined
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
      error: b.state === 'failed' ? b.result : undefined,
      entries,
      after: [],
    }
  })
  const [stopping, setStopping] = createSignal(false)
  const stop = () => {
    setStopping(true)
    const tell = toastHere()
    void call({ op: 'stop_agent', thread: props.thread, tool: props.tool }).catch((e) => {
      setStopping(false)
      tell(errorText(e))
    })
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
              <Btn small kind="danger" class="max-md:h-9" disabled={stopping()} onClick={stop}>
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
