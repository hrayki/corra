import { For, Show, createMemo, createSignal, createUniqueId, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { state } from '../lib/state'
import {
  activeWindows,
  formatReset,
  formatUpdatedAgo,
  limitColumns,
  limitPools,
  limitTone,
  limitVerdict,
  windowPace,
  windowPct,
} from '../lib/usage'
import type { AgentKind } from '../proto/AgentKind'
import { PLANS } from '../lib/hub'
import type { AgentUsage } from '../proto/AgentUsage'
import type { UsageWindow } from '../proto/UsageWindow'
import { ago } from '../lib/format'
import { SeatIcon } from './icons'
import { Told } from './Told'

export type Limits = { id: string; agent: AgentKind; name: string; badge: string; usage?: AgentUsage }

const STALE_MS = 15 * 60_000
const TEXT_TONE = { bad: 'text-bad', warn: 'text-warn', plain: 'text-ink' }
const LINE_TONE = { bad: 'text-bad', warn: 'text-warn', plain: 'text-mute' }
const BAR_TONE = { bad: 'bg-bad', warn: 'bg-warn', plain: 'bg-ink/60' }

function emptyText(agent: AgentKind): string {
  const harness = state.harnesses.find((h) => h.kind === agent)
  const plan = state.plans[agent]?.state
  if (!PLANS[agent]) return `No limits to show yet. ${harness?.name ?? 'It'} reports them only on a plan.`
  if (plan === 'signed_out' || plan === 'ended') {
    return `Continue with ${PLANS[agent]} in Settings › Accounts to see ${harness?.name ?? 'its'} limits here. An API key doesn’t report them.`
  }
  return 'No live limit readings available yet.'
}

export function UsageLimits(props: { rows: Limits[]; now: number }) {
  const columns = createMemo(() =>
    limitColumns(
      props.rows.flatMap((r) => activeWindows(r.usage, props.now)),
      props.now,
    ),
  )
  return (
    <Show
      when={props.rows.length}
      fallback={<p class="py-2.5 text-[12.5px] leading-relaxed text-mute">No agent has reported a usage limit yet.</p>}
    >
      <Columns columns={columns()} class="pt-2 pb-1.5 text-[11.5px] font-medium text-faint" name="Used so far">
        {(head) => <span class="text-right">{head}</span>}
      </Columns>
      <div class="divide-y divide-line">
        <For each={props.rows.map((r) => r.id)}>
          {(id) => (
            <Show when={props.rows.find((r) => r.id === id)}>{(row) => <Agent {...row()} columns={columns()} now={props.now} />}</Show>
          )}
        </For>
      </div>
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
              <p class="mt-0.5 pl-[23px] text-[12px] leading-snug text-mute">
                <Told text={emptyText(props.agent)} />
              </p>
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
