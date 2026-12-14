import { tokens } from './format.ts'
import type { AgentKind } from '../proto/AgentKind.ts'
import type { LimitReading } from '../proto/LimitReading.ts'
import type { UsageFilter } from '../proto/UsageFilter.ts'
import type { UsageRange } from '../proto/UsageRange.ts'
import type { UsageTotals } from '../proto/UsageTotals.ts'

export const RANGES: { value: UsageRange; label: string }[] = [
  { value: 'day', label: '24 hours' },
  { value: '7d', label: '7 days' },
  { value: '30d', label: '30 days' },
  { value: 'all', label: 'All time' },
]

export const SERIES: Record<AgentKind, number> = { claude: 1, codex: 2, antigravity: 3, opencode: 4 }

export const bySeries = (a: AgentKind, b: AgentKind) => SERIES[a] - SERIES[b]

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
  const unpriced = t.unpriced_tokens > 0 ? `${tokens(t.unpriced_tokens)} tokens from models with no known price aren't in this total.` : ''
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

export type LimitPoint = { at: number; pct: number | undefined; blocked: boolean }

export type LimitEvent = { kind: 'hit' | 'resume'; at: number; thread?: string; window: string }

export type LimitLine = {
  agent: AgentKind
  window: string
  label: string
  points: LimitPoint[]
  hits: LimitEvent[]
  resumes: LimitEvent[]
}

export function limitLines(readings: LimitReading[], since: number, until: number): LimitLine[] {
  const lines = new Map<string, LimitLine>()
  const resets = new Map<string, number | undefined>()
  const resumes: LimitReading[] = []
  const hits: LimitEvent[] = []
  const put = (line: LimitLine, p: LimitPoint) => {
    const at = Math.max(p.at, since)
    if (line.points.at(-1)?.at === at) line.points.pop()
    line.points.push({ ...p, at })
  }
  for (const r of [...readings].sort((a, b) => a.at - b.at)) {
    if (r.cause === 'resume') {
      if (r.at >= since) resumes.push(r)
      continue
    }
    const id = `${r.agent} ${r.window}`
    let line = lines.get(id)
    if (!line) {
      line = { agent: r.agent, window: r.window, label: r.label, points: [], hits: [], resumes: [] }
      lines.set(id, line)
    }
    line.label = r.label || line.label
    const reset = resets.get(id)
    if (line.points.at(-1)?.pct !== undefined && reset !== undefined && reset < r.at) put(line, { at: reset, pct: 0, blocked: false })
    put(line, { at: r.at, pct: r.blocked ? 100 : r.used_pct, blocked: r.blocked })
    resets.set(id, r.resets_at)
    if (r.cause !== 'hit') continue
    const hit: LimitEvent = { kind: 'hit', at: r.at, thread: r.thread, window: r.window }
    hits.push(hit)
    if (r.at >= since) line.hits.push(hit)
  }
  for (const [id, line] of lines) {
    const reset = resets.get(id)
    if (line.points.at(-1)?.pct !== undefined && reset !== undefined && reset <= until) put(line, { at: reset, pct: 0, blocked: false })
  }
  const all = [...lines.values()].filter((l) => l.points.some((p) => p.pct !== undefined))
  for (const r of resumes) {
    const mine = all.filter((l) => l.agent === r.agent)
    const hit = hits.findLast((h) => h.at <= r.at && mine.some((l) => l.window === h.window) && (!r.thread || h.thread === r.thread))
    const line = mine.find((l) => !hit || l.window === hit.window)
    line?.resumes.push({ kind: 'resume', at: r.at, thread: r.thread, window: line.window })
  }
  return all
}

export type Cluster<T> = { items: T[]; x0: number; x1: number }

export function clusters<T>(items: T[], x: (item: T) => number, gap: number): Cluster<T>[] {
  const out: Cluster<T>[] = []
  for (const [item, at] of items.map((i) => [i, x(i)] as const).sort((a, b) => a[1] - b[1])) {
    const last = out.at(-1)
    if (last && at - last.x1 < gap) {
      last.items.push(item)
      last.x1 = at
    } else out.push({ items: [item], x0: at, x1: at })
  }
  return out
}
