import { Show, Suspense, createMemo, createSignal, lazy, onMount, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import Gauge from '~glyph/gauge'
import { hubConnected, loaded, state } from '../lib/state'
import { chatgpt, refreshUsage } from '../lib/hub'
import { limitedNow, usageProviders } from '../lib/usage'
import { MAIN, seatsOf } from '../lib/accounts'
import { closes } from '../lib/nav'
import { now } from '../lib/now'
import { lazyPart } from '../lib/version'
import type { Limits } from './UsageLimits'

const UsageLimits = lazy(lazyPart(() => import('./UsageLimits').then((m) => ({ default: m.UsageLimits }))))

export function UsageMeter() {
  onMount(() => {
    if (state.chatgpt === null && hubConnected()) {
      void chatgpt('chatgpt_auth').catch((e) => console.warn("couldn't fetch the ChatGPT sign-in", e))
    }
  })
  const [open, setOpen] = createSignal(false)
  const [pos, setPos] = createSignal({ x: 0, y: 0, w: 0, h: 0 })
  let btn!: HTMLButtonElement

  const rows = createMemo((): Limits[] => {
    const known = new Set(usageProviders(state.harnesses, state.usage, state.threads, now()).map((p) => p.agent))
    return seatsOf(
      state.harnesses.filter((h) => h.supports_usage),
      state.accounts,
    )
      .filter((s) => s.account !== MAIN || known.has(s.agent))
      .map((s) => ({
        id: `${s.agent}:${s.account}`,
        agent: s.agent,
        name: s.label,
        badge: s.name,
        usage: s.account === MAIN ? state.usage[s.agent] : state.accounts.find((a) => a.id === s.account)?.usage,
      }))
  })
  const anyBlocked = createMemo(() => rows().some((p) => limitedNow(p.usage, now())))

  const close = () => setOpen(false)
  closes(open, close)

  const toggle = () => {
    if (open()) return close()
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, w: r.width, h: r.height })
    setOpen(true)
    void refreshUsage().catch(() => {})
  }

  const style = (): JSX.CSSProperties => {
    const p = pos()
    const vw = window.innerWidth
    const width = Math.min(348, vw - 16)
    const left = Math.max(8, Math.min(p.x, vw - width - 8))
    return {
      position: 'fixed',
      top: `${p.y + p.h + 6}px`,
      left: `${left}px`,
      width: `${width}px`,
    }
  }

  return (
    <Show when={loaded()} fallback={<span class="size-9 shrink-0" />}>
      <>
        <button
          data-ui="button"
          ref={btn}
          type="button"
          aria-label={anyBlocked() ? 'Usage limits (limit reached)' : 'Usage limits'}
          title={anyBlocked() ? 'Usage limits (limit reached)' : 'Usage limits'}
          aria-haspopup="dialog"
          aria-expanded={open()}
          onPointerEnter={() => void UsageLimits.preload()}
          onClick={toggle}
          class="relative flex size-9 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/[0.06] hover:text-ink"
          classList={{ 'bg-ink/[0.07] text-ink': open() }}
        >
          <Gauge size={17} />
          <Show when={anyBlocked()}>
            <span class="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-bad" />
          </Show>
        </button>

        <Show when={open()}>
          <Portal>
            <div class="fixed inset-0 z-40" onClick={close} />
            <div
              role="dialog"
              aria-label="Usage limits"
              data-ui="dialog"
              style={style()}
              class="z-50 max-h-[80vh] overflow-y-auto rounded-xl border border-line px-4 py-1.5 text-[13px] shadow-[var(--shadow)]"
            >
              <Suspense>
                <UsageLimits rows={rows()} now={now()} />
              </Suspense>
            </div>
          </Portal>
        </Show>
      </>
    </Show>
  )
}
