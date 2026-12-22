import { Show, createMemo, createResource, createSignal, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { harnessOf, hubConnected, state } from '../lib/state'
import { tokens } from '../lib/format'
import { allTokens, cost, priceOf, priceText } from '../lib/usageStats'
import { AgentCost, ModelCosts, UsageFigures, cachedReport, usageReport } from './usage/parts'
import { escapeCloses } from '../lib/keymap'

function threadCost(thread: () => string) {
  const finished = createMemo(() => {
    const v = state.views[thread()]
    return v ? v.turns.filter((t) => t.outcome).length : null
  })
  const ask = createMemo(() => {
    const turns = finished()
    if (!hubConnected() || turns === null) return null
    if (turns === 0 && state.earlier[thread()] == null) return null
    return { thread: thread(), turns }
  })
  const [data] = createResource(ask, (a) => usageReport('all', {}, a.thread))
  const report = () => (data.state === 'errored' ? undefined : (data.latest ?? cachedReport('all', {}, thread())))
  const label = () => {
    const t = report()?.totals
    if (!t?.turns) return ''
    return cost(t) > 0 ? priceText(t) : priceOf(t).kind === 'unpriced' ? `${tokens(allTokens(t))} tokens` : '$0'
  }
  return { report, label }
}

export function ThreadCost(props: { thread: string; children: (cost: () => string) => JSX.Element }) {
  const { label } = threadCost(() => props.thread)
  return <Show when={label()}>{props.children(label)}</Show>
}

export function ThreadUsage(props: {
  thread: string
  class: string
  before?: JSX.Element
  children: (cost: () => string) => JSX.Element
  onOpen?: (open: boolean) => void
}) {
  const { report, label } = threadCost(() => props.thread)
  const by = () => {
    const t = state.threads[props.thread]
    return t ? harnessOf(t.agent).name : undefined
  }
  const [open, setOpenRaw] = createSignal(false)
  const setOpen = (v: boolean) => {
    setOpenRaw(v)
    props.onOpen?.(v)
  }
  const [pos, setPos] = createSignal({ x: 0, y: 0, h: 0 })
  let btn!: HTMLButtonElement
  const close = () => setOpen(false)
  escapeCloses(open, close)
  const toggle = () => {
    if (open()) return close()
    const r = btn.getBoundingClientRect()
    setPos({ x: r.right, y: r.top, h: r.height })
    setOpen(true)
  }
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const vw = window.innerWidth
    const width = Math.min(340, vw - 16)
    return {
      position: 'fixed',
      top: `${p.y + p.h + 6}px`,
      left: `${Math.max(8, Math.min(p.x - width, vw - width - 8))}px`,
      width: `${width}px`,
      'max-height': `min(80vh, ${window.innerHeight - p.y - p.h - 14}px)`,
    }
  }
  return (
    <Show when={label()}>
      {props.before}
      <button
        data-ui="button"
        ref={btn}
        type="button"
        class={props.class}
        classList={{ 'bg-ink/5 text-ink': open() }}
        aria-haspopup="dialog"
        aria-expanded={open()}
        aria-label={`Usage of this thread: ${label()}`}
        title="Usage of this thread"
        onClick={toggle}
      >
        {props.children(label)}
      </button>
      <Show when={open() && report()}>
        {(r) => (
          <Portal>
            <div class="fixed inset-0 z-40" onClick={close} />
            <div
              role="dialog"
              aria-label="Usage of this thread"
              data-ui="dialog"
              style={style()}
              class="z-50 overflow-y-auto rounded-xl border border-line p-4 text-[13px] shadow-[var(--shadow)]"
            >
              <AgentCost totals={r().totals} by={by()} size="small" />
              <div class="mt-5">
                <UsageFigures totals={r().totals} compact />
              </div>
              <div class="-mx-4 mt-4 -mb-4 border-t border-line">
                <ModelCosts models={r().models} />
              </div>
            </div>
          </Portal>
        )}
      </Show>
    </Show>
  )
}
