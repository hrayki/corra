import { For, Show, createMemo, createSignal, onMount, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import Gauge from 'lucide-solid/icons/gauge'
import { hubConnected, loaded, state } from '../lib/state'
import { chatgpt, refreshUsage } from '../lib/hub'
import {
  activeWindows,
  formatReset,
  formatUpdatedAgo,
  limitedNow,
  usageProviders,
  windowPace,
  windowPct,
  windowTone,
  windowValue,
} from '../lib/usage'
import type { AgentKind } from '../proto/AgentKind'
import { AgentIcon } from './icons'
import { escapeCloses } from '../lib/keymap'

export const TEXT_TONE = { bad: 'text-bad', warn: 'text-warn', plain: 'text-ink' }

function emptyText(agent: AgentKind): string {
  const harness = state.harnesses.find((h) => h.kind === agent)
  if (harness?.protocol !== 'codex_app_server') return 'No live limit readings available yet.'
  if (state.chatgpt?.state === 'signed_out' || state.chatgpt?.state === 'ended') {
    return 'Sign in with ChatGPT in Settings → Agents to see Codex limits here. An API key doesn’t report them.'
  }
  return 'No live limit readings available yet.'
}

export function UsageMeter() {
  onMount(() => {
    if (state.chatgpt === null && hubConnected()) {
      void chatgpt('chatgpt_auth').catch((e) => console.warn("couldn't fetch the ChatGPT sign-in", e))
    }
  })
  const [open, setOpen] = createSignal(false)
  const [now, setNow] = createSignal(Date.now())
  const [pos, setPos] = createSignal({ x: 0, y: 0, w: 0, h: 0 })
  let btn!: HTMLButtonElement

  const providers = createMemo((): { agent: AgentKind; name: string }[] =>
    usageProviders(state.harnesses, state.usage, state.threads, now()),
  )

  const anyBlocked = createMemo(() => providers().some((p) => limitedNow(state.usage[p.agent], now())))

  const close = () => setOpen(false)
  escapeCloses(open, close)

  const toggle = () => {
    if (open()) return close()
    setNow(Date.now())
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, w: r.width, h: r.height })
    setOpen(true)
    void refreshUsage().catch(() => {})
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

  const barTone = { bad: 'bg-bad', warn: 'bg-warn', plain: 'bg-ink/75' }

  return (
    <Show when={loaded()}>
      <>
        <button
          data-ui="button"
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
              data-ui="dialog"
              style={style()}
              class="z-50 max-h-[80vh] overflow-y-auto rounded-xl border border-line p-4 text-[13px] shadow-[var(--shadow)]"
            >
              <div class="text-[11.5px] font-medium text-faint">Usage limits</div>

              <Show when={!providers().length}>
                <p class="mt-2.5 text-[12.5px] leading-relaxed text-mute">No agent has reported a usage limit yet.</p>
              </Show>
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

                        <Show when={usage()?.error}>{(err) => <p class="mt-2.5 text-[12.5px] leading-relaxed text-bad">{err()}</p>}</Show>
                        <Show when={!windows().length && !usage()?.error}>
                          <p class="mt-2.5 text-[12.5px] leading-relaxed text-mute">{emptyText(p.agent)}</p>
                        </Show>
                        <Show when={windows().length > 0}>
                          <div class="mt-2.5 space-y-3">
                            <For each={windows()}>
                              {(w) => {
                                const pct = () => windowPct(w)
                                const pace = () => windowPace(w, now())
                                return (
                                  <div>
                                    <div class="flex items-baseline justify-between gap-2">
                                      <span class="text-[13px] font-medium text-ink/90">{w.label}</span>
                                      <span class={`num text-[12.5px] font-medium ${TEXT_TONE[windowTone(w)]}`}>{windowValue(w)}</span>
                                    </div>
                                    <div class="relative mt-1.5 h-1.5 w-full rounded-full bg-ink/[0.09]">
                                      <div
                                        class={`h-full rounded-full transition-[width] duration-200 ${barTone[windowTone(w)]}`}
                                        style={{ width: `${pct()}%` }}
                                      />
                                      <Show when={pace()}>
                                        {(pc) => (
                                          <span
                                            class="pointer-events-none absolute top-[-2px] h-[10px] w-[2px] -translate-x-1/2 rounded-full bg-ink/45"
                                            style={{ left: `${pc().elapsedPct}%` }}
                                            title={`${pc().elapsedPct}% of the window has passed`}
                                          />
                                        )}
                                      </Show>
                                    </div>
                                    <Show when={pace()?.text || w.resets_at !== undefined || w.detail}>
                                      <div class="mt-1.5 flex flex-col gap-0.5 text-[11.5px] leading-snug">
                                        <Show when={pace()?.text ? pace() : undefined}>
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
                          </div>
                        </Show>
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
