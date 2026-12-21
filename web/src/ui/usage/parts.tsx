import { For, Show, createSignal, onCleanup, onMount, type JSX } from 'solid-js'
import { call } from '../../lib/transport'
import { duration, tokens } from '../../lib/format'
import { cachedUsageReport, storeUsageReport } from '../../lib/usageCache'
import { allTokens, cacheHit, cost, costNote, money, perTurn, priceDetail, priceOf, priceText } from '../../lib/usageStats'
import type { UsageFilter } from '../../proto/UsageFilter'
import type { UsageGroup } from '../../proto/UsageGroup'
import type { UsageRange } from '../../proto/UsageRange'
import type { UsageReport } from '../../proto/UsageReport'
import type { UsageTotals } from '../../proto/UsageTotals'

const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone

export function usageReport(range: UsageRange, filter: UsageFilter = {}, thread?: string): Promise<UsageReport> {
  const z = zone()
  return call({ op: 'usage_stats', range, filter, thread, zone: z }).then((report) => {
    storeUsageReport(range, filter, thread, z, report)
    return report
  })
}

export function cachedReport(range: UsageRange, filter: UsageFilter = {}, thread?: string): UsageReport | undefined {
  return cachedUsageReport(range, filter, thread, zone())
}

export function width(el: () => HTMLElement | undefined) {
  const [w, setW] = createSignal(0)
  onMount(() => {
    const node = el()
    if (!node) return
    setW(node.clientWidth)
    const ro = new ResizeObserver(() => setW(node.clientWidth))
    ro.observe(node)
    onCleanup(() => ro.disconnect())
  })
  return w
}

export function Price(props: { totals: UsageTotals; class?: string }) {
  const unpriced = () => priceOf(props.totals).kind === 'unpriced'
  return (
    <span
      class={`num whitespace-nowrap ${props.class ?? ''}`}
      classList={{ 'text-mute': unpriced() }}
      title={priceDetail(props.totals) || undefined}
    >
      {priceText(props.totals)}
    </span>
  )
}

export function UsageFigures(props: { totals: UsageTotals; by?: string; compact?: boolean }) {
  const t = () => props.totals
  const turn = () => perTurn(t())
  return (
    <div>
      <div class="text-[12.5px] text-mute">API-equivalent cost</div>
      <div
        class="font-semibold tracking-tight text-ink"
        classList={{ 'text-[40px] leading-[48px]': !props.compact, 'text-[26px] leading-8': !!props.compact }}
      >
        {priceOf(t()).kind === 'unpriced' ? 'No price' : money(cost(t()))}
      </div>
      <Show when={costNote(t(), props.by)}>
        <p class="mt-0.5 text-[12.5px] text-mute">{costNote(t(), props.by)}</p>
      </Show>
      <dl class="mt-5 grid gap-x-6 gap-y-4" classList={{ 'grid-cols-2 sm:grid-cols-4': !props.compact, 'grid-cols-2': !!props.compact }}>
        <Figure
          label="Tokens"
          value={tokens(allTokens(t()))}
          detail={`${tokens(t().input_tokens)} in · ${tokens(t().output_tokens)} out${t().reasoning_tokens > 0 ? `, ${tokens(t().reasoning_tokens)} of it reasoning` : ''}`}
        />
        <Figure
          label="Cache hits"
          value={cacheHit(t())}
          detail={`${tokens(t().cache_read_tokens)} read · ${tokens(t().cache_write_tokens)} written`}
        />
        <Figure
          label="Turns"
          value={t().turns.toLocaleString('en-US')}
          detail={t().compactions === 1 ? '1 compaction' : `${t().compactions.toLocaleString('en-US')} compactions`}
        />
        <Figure
          label="Average turn"
          value={turn().ms !== undefined ? duration(turn().ms!) : '—'}
          detail={turn().usd !== undefined ? `${money(turn().usd!)} a turn` : 'No priced turns'}
        />
      </dl>
    </div>
  )
}

function Figure(props: { label: string; value: string; detail: string }) {
  return (
    <div class="min-w-0">
      <dt class="text-[12px] text-mute">{props.label}</dt>
      <dd class="mt-0.5 text-[17px] leading-6 font-semibold text-ink">{props.value}</dd>
      <dd class="num text-[11.5px] text-faint">{props.detail}</dd>
    </div>
  )
}

export function Breakdown(props: {
  groups: UsageGroup[]
  name: (g: UsageGroup) => string
  icon?: (key: string) => JSX.Element
  detail?: (g: UsageGroup) => string | undefined
  picked?: string
  onPick?: (key: string) => void
  pickLabel?: string
}) {
  const byCost = () => props.groups.some((g) => cost(g.totals) > 0)
  const measure = (t: UsageTotals) => (byCost() ? cost(t) : allTokens(t))
  const most = () => Math.max(...props.groups.map((g) => measure(g.totals)), 0)
  return (
    <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
      <For each={props.groups}>
        {(g) => {
          const picked = () => props.picked === g.key
          const body = (
            <>
              <div class="flex items-center gap-2">
                <Show when={props.icon}>{(icon) => icon()(g.key)}</Show>
                <span class="min-w-0 flex-1 truncate text-[13.5px] text-ink" title={g.key}>
                  {props.name(g)}
                </span>
                <Price totals={g.totals} class="text-[13.5px] font-medium text-ink" />
                <span class="num w-12 shrink-0 text-right text-[12px] text-faint">{tokens(allTokens(g.totals))}</span>
              </div>
              <div class="mt-1.5 h-1.5 w-full rounded-full bg-ink/[0.07]">
                <div
                  class="h-full rounded-full"
                  classList={{ 'bg-ink/70': !props.picked || picked(), 'bg-ink/30': !!props.picked && !picked() }}
                  style={{ width: `${most() > 0 ? Math.max(measure(g.totals) > 0 ? 1 : 0, (measure(g.totals) / most()) * 100) : 0}%` }}
                />
              </div>
              <Show when={props.detail?.(g)}>{(d) => <div class="num mt-1 text-[12px] text-mute">{d()}</div>}</Show>
            </>
          )
          return (
            <Show when={props.onPick} fallback={<div class="px-4 py-2.5">{body}</div>}>
              {(pick) => (
                <button
                  data-ui="button"
                  type="button"
                  class="block w-full px-4 py-2.5 text-left hover:bg-ink/[0.03]"
                  classList={{ 'bg-ink/[0.05] hover:bg-ink/[0.06]': picked() }}
                  aria-pressed={picked()}
                  title={picked() ? 'Show everything again' : props.pickLabel}
                  onClick={() => pick()(g.key)}
                >
                  {body}
                </button>
              )}
            </Show>
          )
        }}
      </For>
    </div>
  )
}
