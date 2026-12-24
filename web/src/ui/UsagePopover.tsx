import { For, Show, createMemo, createSignal, createUniqueId, onMount, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Gauge from 'lucide-solid/icons/gauge'
import { hubConnected, loaded, state } from '../lib/state'
import { chatgpt, refreshUsage } from '../lib/hub'
import {
  activeWindows,
  formatReset,
  formatUpdatedAgo,
  limitColumns,
  limitPools,
  limitTone,
  limitVerdict,
  limitedNow,
  usageProviders,
  windowPace,
  windowPct,
} from '../lib/usage'
import type { AgentKind } from '../proto/AgentKind'
import type { UsageWindow } from '../proto/UsageWindow'
import { MAIN, seatsOf } from '../lib/accounts'
import type { AgentUsage } from '../proto/AgentUsage'
import { SeatIcon } from './icons'
import { escapeCloses } from '../lib/keymap'
import { ago } from '../lib/format'

const STALE_MS = 15 * 60_000
const TEXT_TONE = { bad: 'text-bad', warn: 'text-warn', plain: 'text-ink' }
const LINE_TONE = { bad: 'text-bad', warn: 'text-warn', plain: 'text-mute' }
const BAR_TONE = { bad: 'bg-bad', warn: 'bg-warn', plain: 'bg-ink/60' }

function emptyText(agent: AgentKind): string {
  const harness = state.harnesses.find((h) => h.kind === agent)
  if (harness?.protocol !== 'codex_app_server') return 'No live limit readings available yet.'
  if (state.chatgpt?.state === 'signed_out' || state.chatgpt?.state === 'ended') {
    return 'Sign in with ChatGPT in Settings → Accounts to see Codex limits here. An API key doesn’t report them.'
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

  const providers = createMemo((): Limits[] => {
    const known = new Set(usageProviders(state.harnesses, state.usage, state.threads, now()).map((p) => p.agent))
    return seatsOf(
      state.harnesses.filter((h) => h.supports_usage),
      state.accounts,
    )
      .filter((s) => s.account !== MAIN || known.has(s.agent))
      .map((s) => ({
        agent: s.agent,
        name: s.label,
        badge: s.name,
        usage: s.account === MAIN ? state.usage[s.agent] : state.accounts.find((a) => a.id === s.account)?.usage,
      }))
  })
  const columns = createMemo(() =>
    limitColumns(
      providers().flatMap((p) => activeWindows(p.usage, now())),
      now(),
    ),
  )
  const anyBlocked = createMemo(() => providers().some((p) => limitedNow(p.usage, now())))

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
              class="z-50 max-h-[80vh] overflow-y-auto rounded-xl border border-line px-4 py-1.5 text-[13px] shadow-[var(--shadow)]"
            >
              <Show
                when={providers().length}
                fallback={<p class="py-2.5 text-[12.5px] leading-relaxed text-mute">No agent has reported a usage limit yet.</p>}
              >
                <Columns columns={columns()} class="pt-2 pb-1.5 text-[11.5px] font-medium text-faint" name="Used so far">
                  {(head) => <span class="text-right">{head}</span>}
                </Columns>
                <div class="divide-y divide-line">
                  <For each={providers()}>{(p) => <Agent {...p} columns={columns()} now={now()} />}</For>
                </div>
              </Show>
            </div>
          </Portal>
        </Show>
      </>
    </Show>
  )
}

function Columns(props: { columns: string[]; name: JSX.Element; class?: string; children: (head: string) => JSX.Element }) {
  return (
    <div
      class={`grid items-start gap-x-3 ${props.class ?? ''}`}
      style={{ 'grid-template-columns': `minmax(0, 1fr) repeat(${props.columns.length}, 44px)` }}
    >
      <span class="min-w-0">{props.name}</span>
      <For each={props.columns}>{(head) => props.children(head)}</For>
    </div>
  )
}

type Limits = { agent: AgentKind; name: string; badge: string; usage?: AgentUsage }

function Agent(props: Limits & { columns: string[]; now: number }) {
  const [open, setOpen] = createSignal(false)
  const usage = () => props.usage
  const windows = createMemo(() => activeWindows(usage(), props.now))
  const pools = createMemo(() => limitPools(windows(), props.now))
  const main = () => pools().find((p) => p.name === '')
  const verdict = () => limitVerdict(windows(), props.now)
  const updated = () => usage()?.updated_at ?? 0
  const stale = () => updated() > 0 && props.now - updated() > STALE_MS
  const details = createUniqueId()
  const name = (
    <span class="flex items-center gap-2 text-[13.5px] leading-5 font-semibold text-ink">
      <SeatIcon agent={props.agent} name={props.badge} />
      <span class="truncate">{props.name}</span>
      <Show when={stale()}>
        <span class="shrink-0 text-[11.5px] font-normal text-faint">{ago(updated())} ago</span>
      </Show>
    </span>
  )
  return (
    <section>
      <Show
        when={windows().length > 0}
        fallback={
          <div class="py-2.5">
            {name}
            <Show when={!usage()?.error}>
              <p class="mt-0.5 pl-[23px] text-[12px] leading-snug text-mute">{emptyText(props.agent)}</p>
            </Show>
          </div>
        }
      >
        <button
          data-ui="button"
          type="button"
          class="-mx-2 block w-[calc(100%+16px)] rounded-lg px-2 py-2.5 text-left hover:bg-ink/[0.03]"
          aria-expanded={open()}
          aria-controls={details}
          onClick={() => setOpen(!open())}
        >
          <Columns columns={props.columns} name={name}>
            {(head) => <Cell head={head} window={main()?.cells[head]} now={props.now} />}
          </Columns>
          <For each={pools().filter((p) => p.name !== '')}>
            {(p) => (
              <Columns
                columns={props.columns}
                class="mt-1.5"
                name={<span class="block truncate pl-[23px] leading-5 text-mute">{p.name}</span>}
              >
                {(head) => <Cell head={head} window={p.cells[head]} now={props.now} />}
              </Columns>
            )}
          </For>
          <span class="mt-0.5 flex items-center gap-2 pl-[23px] text-[12px] leading-[18px]">
            <span class={`min-w-0 flex-1 ${LINE_TONE[verdict().tone]}`}>{verdict().text}</span>
            <ChevronDown size={13} class="shrink-0 text-faint transition-transform duration-150" classList={{ 'rotate-180': open() }} />
          </span>
        </button>
      </Show>
      <Show when={usage()?.error}>
        {(err) => <p class="-mt-1 pb-2.5 pl-[23px] text-[12px] leading-snug text-bad">Couldn’t check just now: {err()}</p>}
      </Show>
      <Show when={open() && windows().length > 0}>
        <div id={details} class="space-y-2 pb-3 pl-[23px]">
          <For each={windows()}>{(w) => <Detail window={w} now={props.now} />}</For>
          <p class="text-[11.5px] text-faint">{formatUpdatedAgo(updated(), props.now)}</p>
        </div>
      </Show>
    </section>
  )
}

function Cell(props: { head: string; window?: UsageWindow; now: number }) {
  return (
    <Show when={props.window} fallback={<span />}>
      {(w) => {
        const tone = () => limitTone(w(), props.now)
        const known = () => w().blocked || w().used_pct !== undefined
        const passed = () => windowPace(w(), props.now)?.elapsedPct
        const passedText = () => (passed() === undefined ? undefined : `${passed()}% of the time has passed`)
        return (
          <span class="block" title={passedText()}>
            <span class="sr-only">{props.head} </span>
            <span
              class={`num block text-right text-[13px] leading-5 font-medium ${tone() === 'plain' && windowPct(w()) === 0 ? 'text-mute' : TEXT_TONE[tone()]}`}
            >
              {known() ? `${windowPct(w())}%` : '—'}
            </span>
            <span class="relative mt-1 block h-[3px] rounded-full bg-ink/[0.09]" aria-hidden="true">
              <span class={`block h-full rounded-full ${BAR_TONE[tone()]}`} style={{ width: `${windowPct(w())}%` }} />
              <Show when={passed() !== undefined}>
                <span
                  data-passed
                  class="absolute -top-[3px] h-[9px] w-[2px] -translate-x-1/2 rounded-full bg-ink shadow-[0_0_0_1.5px_var(--surface)]"
                  style={{ left: `${passed()}%` }}
                />
              </Show>
            </span>
            <span class="sr-only">{passedText()}</span>
          </span>
        )
      }}
    </Show>
  )
}

function Detail(props: { window: UsageWindow; now: number }) {
  const pace = () => windowPace(props.window, props.now)?.text
  return (
    <div class="text-[12px] leading-[18px]">
      <div class="flex flex-wrap items-baseline justify-between gap-x-3">
        <span class="text-ink">{props.window.label}</span>
        <Show when={props.window.resets_at}>{(at) => <span class="num text-mute">{formatReset(at(), props.now)}</span>}</Show>
      </div>
      <Show when={pace()}>
        <div class="num text-mute">{pace()}</div>
      </Show>
      <Show when={props.window.detail}>
        <div class="line-clamp-2 text-mute" title={props.window.detail}>
          {props.window.detail}
        </div>
      </Show>
    </div>
  )
}
