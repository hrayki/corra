import { For, Show, createSignal, onCleanup, onMount } from 'solid-js'
import { call } from '../../lib/transport'
import { duration, tokens } from '../../lib/format'
import { cachedUsageReport, storeUsageReport } from '../../lib/usageCache'
import {
  allTokens,
  amountText,
  cacheHit,
  cost,
  costNote,
  modelName,
  money,
  perTurn,
  priceDetail,
  priceOf,
  priceText,
} from '../../lib/usageStats'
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

export function Headline(props: { label: string; value: string; note?: string; size?: 'second' | 'small' }) {
  return (
    <div class="min-w-0">
      <div class="text-[12.5px] text-mute">{props.label}</div>
      <div
        class="font-semibold tracking-tight text-ink"
        classList={{
          'text-[40px] leading-[48px]': !props.size,
          'text-[26px] leading-8 sm:h-12 sm:leading-[55px]': props.size === 'second',
          'text-[26px] leading-8': props.size === 'small',
        }}
      >
        {props.value}
      </div>
      <Show when={props.note}>
        <p class="mt-0.5 text-[12.5px] text-pretty text-mute">{props.note}</p>
      </Show>
    </div>
  )
}

export function AgentCost(props: { totals: UsageTotals; by?: string; size?: 'small' }) {
  return (
    <Headline label="Agents at API prices" value={amountText(props.totals)} note={costNote(props.totals, props.by)} size={props.size} />
  )
}

export function UsageFigures(props: { totals: UsageTotals; compact?: boolean }) {
  const t = () => props.totals
  const turn = () => perTurn(t())
  return (
    <dl class="grid gap-x-6 gap-y-4" classList={{ 'grid-cols-2 sm:grid-cols-4': !props.compact, 'grid-cols-2': !!props.compact }}>
      <Figure
        label="Tokens"
        value={tokens(allTokens(t()))}
        detail={`${tokens(t().input_tokens)} in · ${tokens(t().output_tokens)} out`}
        title={t().reasoning_tokens > 0 ? `${tokens(t().reasoning_tokens)} of the output is reasoning` : undefined}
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
  )
}

function Figure(props: { label: string; value: string; detail: string; title?: string }) {
  return (
    <div class="min-w-0" title={props.title}>
      <dt class="text-[12px] text-mute">{props.label}</dt>
      <dd class="mt-0.5 text-[17px] leading-6 font-semibold text-ink">{props.value}</dd>
      <dd class="num text-[11.5px] text-faint">{props.detail}</dd>
    </div>
  )
}

export function ModelCosts(props: { models: UsageGroup[] }) {
  const byCost = () => props.models.some((g) => cost(g.totals) > 0)
  const measure = (t: UsageTotals) => (byCost() ? cost(t) : allTokens(t))
  const most = () => Math.max(...props.models.map((g) => measure(g.totals)), 0)
  return (
    <div class="divide-y divide-line">
      <For each={props.models}>
        {(g) => (
          <div class="px-4 py-2.5">
            <div class="flex items-center gap-2">
              <span class="min-w-0 flex-1 truncate text-[13.5px] text-ink" title={g.key}>
                {modelName(g)}
              </span>
              <Price totals={g.totals} class="text-[13.5px] font-medium text-ink" />
              <span class="num w-12 shrink-0 text-right text-[12px] text-faint">{tokens(allTokens(g.totals))}</span>
            </div>
            <Bar part={measure(g.totals)} of={most()} class="mt-1.5" />
          </div>
        )}
      </For>
    </div>
  )
}

export function Bar(props: { part: number; of: number; color?: string; dim?: boolean; class?: string }) {
  const pct = () => (props.of > 0 && props.part > 0 ? Math.max(1, (props.part / props.of) * 100) : 0)
  return (
    <div class={`h-1.5 rounded-full bg-ink/[0.07] ${props.class ?? ''}`} aria-hidden="true">
      <div
        class="h-full rounded-full"
        classList={{ 'bg-ink/65': !props.color, 'opacity-40': !!props.dim }}
        style={{ width: `${pct()}%`, ...(props.color ? { background: props.color } : {}) }}
      />
    </div>
  )
}
