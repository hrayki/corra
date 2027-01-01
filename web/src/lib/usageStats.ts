import { tokens } from './format.ts'
import type { AgentKind } from '../proto/AgentKind.ts'
import type { MachineSpend } from '../proto/MachineSpend.ts'
import type { UsageFilter } from '../proto/UsageFilter.ts'
import type { UsageGroup } from '../proto/UsageGroup.ts'
import type { UsageRange } from '../proto/UsageRange.ts'
import type { UsageTotals } from '../proto/UsageTotals.ts'

export const RANGES: { value: UsageRange; label: string }[] = [
  { value: 'day', label: '24 hours' },
  { value: '7d', label: '7 days' },
  { value: '30d', label: '30 days' },
  { value: 'all', label: 'All time' },
]

export const SERIES: Record<AgentKind, number> = { claude: 1, antigravity: 3, codex: 2, opencode: 4, grok: 5 }

export const isAgent = (key: string): key is AgentKind => Object.hasOwn(SERIES, key)

export const seriesColor = (agent: AgentKind) => `var(--series-${SERIES[agent]})`

export function money(usd: number): string {
  if (usd <= 0) return '$0'
  if (usd < 0.01) return '<$0.01'
  if (usd < 100) return `$${usd.toFixed(2)}`
  return `$${Math.round(usd).toLocaleString('en-US')}`
}

export const modelName = (g: { key: string; name?: string }) => g.name ?? (g.key === 'unknown' ? 'Unknown model' : g.key)

export const cost = (t: UsageTotals) => t.reported_usd + t.estimated_usd

export const allTokens = (t: UsageTotals) => t.input_tokens + t.output_tokens + t.cache_read_tokens + t.cache_write_tokens

export function cacheHit(t: UsageTotals): string {
  const prompt = t.input_tokens + t.cache_read_tokens + t.cache_write_tokens
  return `${Math.round(prompt > 0 ? (t.cache_read_tokens / prompt) * 100 : 0)}%`
}

export type Price = { kind: 'none' } | { kind: 'unpriced' } | { kind: 'reported' | 'estimated' | 'mixed'; usd: number }

export function priceOf(t: UsageTotals): Price {
  const usd = cost(t)
  if (usd <= 0) return t.unpriced_tokens > 0 ? { kind: 'unpriced' } : { kind: 'none' }
  if (t.estimated_usd <= 0) return { kind: 'reported', usd }
  if (t.reported_usd <= 0) return { kind: 'estimated', usd }
  return { kind: 'mixed', usd }
}

export function priceText(t: UsageTotals): string {
  const p = priceOf(t)
  switch (p.kind) {
    case 'none':
      return '$0'
    case 'unpriced':
      return 'No price'
    case 'estimated':
      return `${money(p.usd)} est.`
    default:
      return money(p.usd)
  }
}

export const amountText = (t: UsageTotals): string => (priceOf(t).kind === 'unpriced' ? 'No price' : money(cost(t)))

export function priceDetail(t: UsageTotals): string {
  const parts: string[] = []
  if (t.reported_usd > 0) parts.push(`${money(t.reported_usd)} reported by the agent`)
  if (t.estimated_usd > 0) parts.push(`${money(t.estimated_usd)} estimated from list prices`)
  if (t.unpriced_tokens > 0) parts.push(`${tokens(t.unpriced_tokens)} tokens with no price`)
  return parts.join(', ')
}

export function costNote(t: UsageTotals, by = 'the agents'): string {
  const p = priceOf(t)
  const split =
    p.kind === 'mixed'
      ? `${money(t.reported_usd)} reported by ${by}, ${money(t.estimated_usd)} estimated from list prices.`
      : p.kind === 'estimated'
        ? 'Estimated from list prices.'
        : p.kind === 'reported'
          ? `Reported by ${by}.`
          : ''
  const unpriced = t.unpriced_tokens > 0 ? `${tokens(t.unpriced_tokens)} tokens from models with no known price aren’t in this total.` : ''
  return [split, unpriced].filter(Boolean).join(' ')
}

export const perTurn = (t: UsageTotals) => ({
  ms: t.timed_turns > 0 ? t.duration_ms / t.timed_turns : undefined,
  usd: t.turns > 0 && cost(t) - t.calls_usd > 0 ? (cost(t) - t.calls_usd) / t.turns : undefined,
})

export type FilterKey = keyof UsageFilter

export function toggled(filter: UsageFilter, key: FilterKey, value: string): UsageFilter {
  const next: Record<string, string | undefined> = { ...filter }
  next[key] = filter[key] === value ? undefined : value
  return Object.fromEntries(Object.entries(next).filter(([, v]) => v !== undefined))
}

export const filtered = (f: UsageFilter) => !!(f.agent || f.model || f.project)

export function ticks(max: number, count = 3): number[] {
  if (max <= 0) return [0, 1]
  const rough = max / count
  const power = 10 ** Math.floor(Math.log10(rough))
  const step = [1, 2, 2.5, 5, 10].map((m) => m * power).find((s) => s >= rough) ?? 10 * power
  const top = Math.ceil(max / step - 1e-9) * step
  return Array.from({ length: Math.round(top / step) + 1 }, (_, i) => Number((i * step).toPrecision(12)))
}

export function moneyAxis(ticks: number[]): (usd: number) => string {
  const cents = ticks.some((t) => !Number.isInteger(t))
  return (usd) => `$${usd.toLocaleString('en-US', { minimumFractionDigits: cents ? 2 : 0, maximumFractionDigits: cents ? 2 : 0 })}`
}

const ALWAYS_SHOWN = 5
const WORTH_A_ROW = 0.01
const WORTH_FOLDING = 3

export function foldSmall<T>(rows: T[], value: (row: T) => number, most = Infinity): { shown: T[]; folded: T[] } {
  const sorted = [...rows].sort((a, b) => value(b) - value(a))
  const total = sorted.reduce((sum, r) => sum + value(r), 0)
  const large = sorted.filter((r) => value(r) >= total * WORTH_A_ROW).length
  const keep = Math.min(most, Math.max(ALWAYS_SHOWN, large))
  if (sorted.length - keep < WORTH_FOLDING) return { shown: sorted, folded: [] }
  return { shown: sorted.slice(0, keep), folded: sorted.slice(keep) }
}

export function sumTotals(all: UsageTotals[]): UsageTotals {
  const sum = { ...all[0] }
  for (const t of all.slice(1)) for (const key of Object.keys(sum) as (keyof UsageTotals)[]) sum[key] += t[key]
  return sum
}

export function withDeletedTogether(
  groups: UsageGroup[],
  exists: (key: string) => boolean,
): { groups: UsageGroup[]; deleted?: UsageGroup } {
  const deleted = groups.filter((g) => !exists(g.key))
  if (deleted.length < 2) return { groups }
  return {
    groups: groups.filter((g) => exists(g.key)),
    deleted: { key: 'deleted', name: `${deleted.length} deleted projects`, totals: sumTotals(deleted.map((g) => g.totals)) },
  }
}

export type MachineTotal = Omit<MachineSpend, 'size' | 'disk_gb'> & { sizes: string[] }

export function byMachine(spans: MachineSpend[]): MachineTotal[] {
  const out = new Map<string, MachineTotal>()
  for (const { size, disk_gb: _, ...m } of [...spans].sort((a, b) => b.usd - a.usd)) {
    const had = out.get(m.machine)
    if (!had) {
      out.set(m.machine, { ...m, sizes: [size] })
      continue
    }
    had.usd += m.usd
    had.awake_ms += m.awake_ms
    had.asleep_ms += m.asleep_ms
    had.at_most ||= m.at_most
    had.billed ||= m.billed
    if (!had.sizes.includes(size)) had.sizes.push(size)
  }
  return [...out.values()]
}

export const upTo = (usd: number, atMost: boolean) => (atMost && usd > 0 ? `up to ${money(usd)}` : money(usd))
