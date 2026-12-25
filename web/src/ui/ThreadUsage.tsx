import { Show, createMemo, createResource, createSignal, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { harnessOf, hubConnected, state } from '../lib/state'
import { tokens } from '../lib/format'
import { allTokens, cost, priceOf, priceText } from '../lib/usageStats'
import { AgentCost, ModelCosts, UsageFigures, cachedReport, usageReport } from './usage/parts'
import type { UsageReport } from '../proto/UsageReport'
import type { AgentKind } from '../proto/AgentKind'
import { escapeCloses } from '../lib/keymap'
import { endOf } from '../lib/popover'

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

export function ThreadUsage(props: { thread: string; class: string; children: (cost: () => string) => JSX.Element }) {
  const { report, label } = threadCost(() => props.thread)
  const by = () => {
    const ran = report()?.agents ?? []
    return ran.length === 1 ? harnessOf(ran[0].key as AgentKind).name : undefined
  }
  const [open, setOpen] = createSignal(false)
  const [at, setAt] = createSignal(new DOMRect())
  let btn!: HTMLButtonElement
  const close = () => setOpen(false)
  escapeCloses(open, close)
  const toggle = () => {
    if (open()) return close()
    setAt(btn.getBoundingClientRect())
    setOpen(true)
  }
  return (
    <Show when={label()}>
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
              style={endOf(at(), 340)}
              class="z-50 overflow-y-auto rounded-xl border border-line p-4 text-[13px] shadow-[var(--shadow)]"
            >
              <Figures report={r()} by={by()} />
            </div>
          </Portal>
        )}
      </Show>
    </Show>
  )
}

function Figures(props: { report: UsageReport; by?: string }) {
  return (
    <>
      <AgentCost totals={props.report.totals} by={props.by} size="small" />
      <div class="mt-5">
        <UsageFigures totals={props.report.totals} compact />
      </div>
      <div class="-mx-4 mt-4 -mb-4 border-t border-line">
        <ModelCosts models={props.report.models} />
      </div>
    </>
  )
}

export function ThreadCost(props: { thread: string }) {
  const { report, label } = threadCost(() => props.thread)
  const by = () => {
    const ran = report()?.agents ?? []
    return ran.length === 1 ? harnessOf(ran[0].key as AgentKind).name : undefined
  }
  return (
    <Show when={label() ? report() : undefined}>
      {(r) => (
        <div class="-mx-4 mt-4 border-t border-line px-4 pt-4">
          <Figures report={r()} by={by()} />
        </div>
      )}
    </Show>
  )
}
