import { Show, Suspense, createMemo, createSignal, lazy, onMount, type JSX } from 'solid-js'
import Gauge from '~glyph/gauge'
import { hubConnected, loaded, state } from '../lib/state'
import type { AgentKind } from '../proto/AgentKind'
import { PLANS, plan, refreshUsage } from '../lib/hub'
import { limitedNow, usageProviders } from '../lib/usage'
import { MAIN, seatsOf } from '../lib/accounts'
import { useAction } from '../lib/action'
import { closes } from '../lib/nav'
import { now } from '../lib/now'
import { lazyPart } from '../lib/version'
import { Popup } from './Popup'
import type { Limits } from './UsageLimits'

const UsageLimits = lazy(lazyPart(() => import('./UsageLimits').then((m) => ({ default: m.UsageLimits }))))

export function UsageMeter() {
  onMount(() => {
    if (!hubConnected()) return
    for (const agent of Object.keys(PLANS) as AgentKind[]) {
      if (!state.plans[agent]) void plan('plan_auth', agent).catch((e) => console.warn("couldn't fetch a sign-in", e))
    }
  })
  const [open, setOpen] = createSignal(false)
  const refreshing = useAction()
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
    void refreshing.run(refreshUsage)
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
          <Popup label="Usage limits" style={style()} class="max-h-[80vh] px-4 py-1.5" close={close}>
            <Suspense>
              <UsageLimits rows={rows()} now={now()} />
            </Suspense>
            <Show when={refreshing.error()}>
              <p class="border-t border-line py-2.5 text-[12px] leading-snug text-bad">Couldn’t refresh these: {refreshing.error()}</p>
            </Show>
          </Popup>
        </Show>
      </>
    </Show>
  )
}
