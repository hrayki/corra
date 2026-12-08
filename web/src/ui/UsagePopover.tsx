import { For, Show, createMemo, createSignal, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import Gauge from 'lucide-solid/icons/gauge'
import { loaded, refreshUsage, state } from '../lib/store'
import { activeWindows, formatReset, formatUpdatedAgo, limitedNow, windowPace } from '../lib/usage'
import type { AgentKind } from '../proto/AgentKind'
import { AgentIcon } from './bits'

const providers = (): { agent: AgentKind; name: string; live: boolean }[] =>
  state.harnesses.filter((h) => h.supports_usage).map((h) => ({ agent: h.kind, name: h.name, live: h.protocol === 'claude_stream' }))

export function UsageMeter() {
  const [open, setOpen] = createSignal(false)
  const [now, setNow] = createSignal(Date.now())
  const [pos, setPos] = createSignal({ x: 0, y: 0, w: 0, h: 0 })
  let btn!: HTMLButtonElement

  const anyBlocked = createMemo(() => providers().some((p) => limitedNow(state.usage[p.agent], now())))

  const close = () => {
    setOpen(false)
    document.removeEventListener('keydown', onKey)
  }
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') close()
  }
  onCleanup(() => document.removeEventListener('keydown', onKey))

  const toggle = () => {
    if (open()) return close()
    setNow(Date.now())
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, w: r.width, h: r.height })
    setOpen(true)
    void refreshUsage().catch(() => {})
    document.addEventListener('keydown', onKey)
  }

  const style = (): JSX.CSSProperties => {
    const p = pos()
    const vw = window.innerWidth
    const width = Math.min(324, vw - 16)
    const left = Math.max(8, Math.min(p.x, vw - width - 8))
    return {
      position: 'fixed',
      top: `${p.y + p.h + 6}px`,
      left: `${left}px`,
      width: `${width}px`,
    }
  }

  const barTone = (pct: number, isBlocked: boolean) => {
    if (isBlocked || pct >= 90) return 'bg-bad'
    if (pct >= 70) return 'bg-warn'
    return 'bg-ink/75'
  }

  return (
    <Show when={loaded()}>
      <>
        <button
          ref={btn}
          type="button"
          aria-label={anyBlocked() ? 'Usage limits (limit reached)' : 'Usage limits'}
          title={anyBlocked() ? 'Usage limits (limit reached)' : 'Usage limits'}
          aria-haspopup="dialog"
          aria-expanded={open()}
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
              style={style()}
              class="z-50 max-h-[80vh] overflow-y-auto rounded-xl border border-line bg-raised p-4 text-[13px] shadow-[var(--shadow)]"
            >
              <div class="text-[11.5px] font-medium tracking-wide text-faint uppercase">Usage limits</div>

              <div class="mt-3 space-y-4">
                <For each={providers()}>
                  {(p, i) => {
                    const usage = () => state.usage[p.agent]
                    const windows = createMemo(() => activeWindows(usage(), now()))
                    const updated = () => usage()?.updated_at ?? 0
                    return (
                      <section classList={{ 'border-t border-line pt-3.5': i() > 0 }}>
                        <div class="flex items-center justify-between gap-2">
                          <div class="flex items-center gap-2 text-[13.5px] font-semibold text-ink">
                            <AgentIcon agent={p.agent} />
                            <span>{p.name}</span>
                          </div>
                          <Show when={updated() > 0}>
                            <span class="text-[11.5px] text-faint">{formatUpdatedAgo(updated(), now())}</span>
                          </Show>
                        </div>

                        <div class="mt-2.5 space-y-3">
                          <For each={windows()}>
                            {(w) => {
                              const pct = () => (w.blocked ? 100 : Math.min(100, Math.max(0, Math.round(w.used_pct ?? 0))))
                              const pace = () => windowPace(w, now())
                              return (
                                <div>
                                  <div class="flex items-baseline justify-between gap-2">
                                    <span class="text-[13px] font-medium text-ink/90">{w.label}</span>
                                    <span
                                      class="num text-[12.5px] font-medium"
                                      classList={{
                                        'text-bad': w.blocked || pct() >= 90,
                                        'text-warn': !w.blocked && pct() >= 70 && pct() < 90,
                                        'text-ink': !w.blocked && pct() < 70,
                                      }}
                                    >
                                      {w.blocked ? 'Limited' : w.used_pct !== undefined ? `${pct()}%` : '—'}
                                    </span>
                                  </div>
                                  <div class="relative mt-1.5 h-1.5 w-full rounded-full bg-ink/[0.09]">
                                    <div
                                      class={`h-full rounded-full transition-[width] duration-200 ${barTone(pct(), w.blocked)}`}
                                      style={{ width: `${pct()}%` }}
                                    />
                                    <Show when={pace()}>
                                      {(pc) => (
                                        <span
                                          class="pointer-events-none absolute top-[-2px] h-[10px] w-[2px] -translate-x-1/2 rounded-full bg-ink/45"
                                          style={{ left: `${pc().elapsedPct}%` }}
                                          title={`${pc().elapsedPct}% of window elapsed`}
                                        />
                                      )}
                                    </Show>
                                  </div>
                                  <Show when={pace() || w.resets_at !== undefined || w.detail}>
                                    <div class="mt-1.5 flex flex-col gap-0.5 text-[11.5px] leading-snug">
                                      <Show when={pace()}>
                                        {(pc) => (
                                          <span
                                            class="num"
                                            classList={{
                                              'text-bad': w.blocked || pc().deltaPts >= 25,
                                              'text-warn': !w.blocked && pc().deltaPts >= 10 && pc().deltaPts < 25,
                                              'text-mute': !w.blocked && pc().deltaPts < 10,
                                            }}
                                          >
                                            {pc().text}
                                          </span>
                                        )}
                                      </Show>
                                      <Show when={w.resets_at !== undefined}>
                                        <span class="num text-faint">{formatReset(w.resets_at!, now())}</span>
                                      </Show>
                                      <Show when={w.detail}>
                                        <span class="line-clamp-2 text-mute" title={w.detail}>
                                          {w.detail}
                                        </span>
                                      </Show>
                                    </div>
                                  </Show>
                                </div>
                              )
                            }}
                          </For>

                          <Show when={!windows().length}>
                            <p class="text-[12px] leading-relaxed text-mute">
                              {p.live
                                ? `Updates live during ${p.name} turns.`
                                : `Updates every 5 minutes while ${p.name} works, and when you open this.`}
                            </p>
                          </Show>
                        </div>
                      </section>
                    )
                  }}
                </For>
              </div>
            </div>
          </Portal>
        </Show>
      </>
    </Show>
  )
}
