import { Show, createMemo, createResource, createSignal, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { state } from '../lib/store'
import { tokens } from '../lib/format'
import { allTokens, modelName, money } from '../lib/usageStats'
import { Breakdown, UsageFigures, usageReport } from './UsageStats'

export function ThreadUsage(props: { thread: string }) {
  const finished = createMemo(() => state.views[props.thread]?.turns.filter((t) => t.outcome).length ?? 0)
  const ask = createMemo(() => (state.conn === 'open' ? { thread: props.thread, turns: finished() } : null))
  const [data] = createResource(ask, (a) => usageReport('all', a.thread))
  const report = () => (data.state === 'errored' ? undefined : data.latest)
  const totals = () => report()?.totals
  const [open, setOpen] = createSignal(false)
  const [pos, setPos] = createSignal({ x: 0, y: 0, h: 0 })
  let btn!: HTMLButtonElement
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') close()
  }
  const close = () => {
    setOpen(false)
    document.removeEventListener('keydown', onKey)
  }
  onCleanup(() => document.removeEventListener('keydown', onKey))
  const toggle = () => {
    if (open()) return close()
    const r = btn.getBoundingClientRect()
    setPos({ x: r.right, y: r.top, h: r.height })
    setOpen(true)
    document.addEventListener('keydown', onKey)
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
    }
  }
  const label = () => {
    const t = totals()
    return t ? (t.cost_usd > 0 ? money(t.cost_usd) : `${tokens(allTokens(t))} tokens`) : ''
  }
  return (
    <Show when={totals() && totals()!.turns > 0}>
      <span class="text-faint">·</span>
      <button
        ref={btn}
        type="button"
        class="num -mx-1 shrink-0 rounded px-1 hover:bg-ink/5 hover:text-ink"
        classList={{ 'bg-ink/5 text-ink': open() }}
        aria-haspopup="dialog"
        aria-expanded={open()}
        aria-label={`Usage of this thread: ${label()}`}
        title="Usage of this thread"
        onClick={toggle}
      >
        {label()}
      </button>
      <Show when={open() && report()}>
        {(r) => (
          <Portal>
            <div class="fixed inset-0 z-40" onClick={close} />
            <div
              role="dialog"
              aria-label="Usage of this thread"
              style={style()}
              class="z-50 max-h-[80vh] overflow-y-auto rounded-xl border border-line bg-raised p-4 text-[13px] shadow-[var(--shadow)]"
            >
              <UsageFigures totals={r().totals} compact />
              <div class="-mx-4 mt-4 -mb-4 border-t border-line [&>div]:rounded-none [&>div]:border-0 [&>div]:bg-transparent">
                <Breakdown groups={r().models} name={modelName} narrow />
              </div>
            </div>
          </Portal>
        )}
      </Show>
    </Show>
  )
}
