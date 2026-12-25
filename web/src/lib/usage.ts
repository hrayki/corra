import { ago } from './format.ts'
import type { AgentKind } from '../proto/AgentKind.ts'
import type { AgentUsage } from '../proto/AgentUsage.ts'
import type { UsageWindow } from '../proto/UsageWindow.ts'

const HOUR_MS = 3600_000
const DAY_MS = 24 * HOUR_MS
const TRUSTED_FROM_PCT = 20

export type UsagePace = {
  elapsedPct: number
  deltaPts: number
  status: 'under' | 'on_track' | 'over'
  runsOutIn?: number
  text?: string
}

export type UsageHarness = {
  kind: AgentKind
  name: string
  supports_usage: boolean
}

export type UsageThread = {
  agent: AgentKind
  hidden_at?: number
}

function durationFromText(text: string, resetsAt: number): number | undefined {
  const s = text.toLowerCase()
  if (/(?:^|[^a-z0-9])(?:monthly|month)(?=$|[^a-z0-9])/.test(s)) return resetsAt - monthBefore(resetsAt)
  const measured = s.match(/(?:^|[^a-z0-9])(\d+)[ _-]?(seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h|days?|d|weeks?|w)(?=$|[^a-z0-9])/)
  if (measured) {
    const count = Number(measured[1])
    const unit = measured[2][0]
    if (unit === 's') return count * 1000
    if (unit === 'm') return count * 60_000
    if (unit === 'h') return count * HOUR_MS
    if (unit === 'd') return count * DAY_MS
    if (unit === 'w') return count * 7 * DAY_MS
  }
  if (/(?:^|[^a-z0-9])five[ _-]?hours?(?=$|[^a-z0-9])/.test(s)) return 5 * HOUR_MS
  if (/(?:^|[^a-z0-9])(?:seven[ _-]?days?|weekly|week)(?=$|[^a-z0-9])/.test(s)) return 7 * DAY_MS
  if (/(?:^|[^a-z0-9])daily(?=$|[^a-z0-9])/.test(s)) return DAY_MS
  return undefined
}

export function windowDurationMs(key: string, resetsAt: number, label = ''): number | undefined {
  const duration = durationFromText(key, resetsAt) ?? durationFromText(label, resetsAt)
  if (duration !== undefined) return duration
  const s = key.toLowerCase()
  if (/(?:^|[^a-z0-9])primary(?=$|[^a-z0-9])/.test(s)) return 5 * HOUR_MS
  if (/(?:^|[^a-z0-9])secondary(?=$|[^a-z0-9])/.test(s)) return 7 * DAY_MS
  return undefined
}

function monthBefore(ms: number): number {
  const at = new Date(ms)
  const day = at.getUTCDate()
  at.setUTCDate(1)
  at.setUTCMonth(at.getUTCMonth() - 1)
  const lastDay = new Date(Date.UTC(at.getUTCFullYear(), at.getUTCMonth() + 1, 0)).getUTCDate()
  at.setUTCDate(Math.min(day, lastDay))
  return at.getTime()
}

export function within(ms: number): string {
  const mins = Math.ceil(ms / 60_000)
  if (mins < 60) return `${mins}m`
  if (ms < HOUR_MS) return '1h'
  if (ms < DAY_MS) {
    const h = Math.floor(ms / HOUR_MS)
    const m = Math.floor((ms % HOUR_MS) / 60_000)
    return m > 0 ? `${h}h ${m}m` : `${h}h`
  }
  const d = Math.floor(ms / DAY_MS)
  const h = Math.floor((ms % DAY_MS) / HOUR_MS)
  return h > 0 ? `${d}d ${h}h` : `${d}d`
}

export function windowPace(w: UsageWindow, now = Date.now()): UsagePace | undefined {
  if (w.resets_at === undefined || w.resets_at <= now || w.used_pct === undefined) return undefined
  const duration = windowDurationMs(w.key, w.resets_at, w.label)
  if (!duration) return undefined
  const remaining = w.resets_at - now
  if (remaining > duration * 1.05) return undefined
  const elapsed = Math.min(duration, Math.max(0, duration - remaining))
  const elapsedPct = Math.round((elapsed / duration) * 100)
  const used = w.blocked ? 100 : Math.min(100, Math.max(0, w.used_pct))
  const deltaPts = Math.round(used) - elapsedPct
  const status: UsagePace['status'] = Math.abs(deltaPts) <= 2 ? 'on_track' : deltaPts < 0 ? 'under' : 'over'
  const pace = { elapsedPct, deltaPts, status }
  if (w.blocked || used === 0 || elapsed < 5 * 60_000 || (used < 1 && elapsedPct < 10)) return pace
  const projected = (used / elapsed) * duration
  if (projected < 100) return { ...pace, text: `On pace for ${Math.min(99, Math.round(projected))}% by the reset` }
  if (used < TRUSTED_FROM_PCT) return { ...pace, text: 'Too early to tell' }
  const left = ((100 - used) / used) * elapsed
  return { ...pace, runsOutIn: left, text: `On pace to reach the limit in ${within(left)}` }
}

export function activeWindows(usage: AgentUsage | undefined, now = Date.now()): UsageWindow[] {
  if (!usage) return []
  const out: UsageWindow[] = []
  for (const w of usage.windows) {
    if (w.resets_at !== undefined && w.resets_at <= now) {
      if (w.key === 'quota' || w.key === 'limit' || /^(seven_day|five_hour)_/.test(w.key)) continue
      out.push({
        key: w.key,
        label: w.label,
        used_pct: 0,
        blocked: false,
      })
      continue
    }
    out.push(w)
  }
  return out
}

export function usageProviders(
  harnesses: UsageHarness[],
  usage: Partial<Record<AgentKind, AgentUsage>>,
  threads: Record<string, UsageThread>,
  now = Date.now(),
): { agent: AgentKind; name: string }[] {
  const usedAgents = new Set(
    Object.values(threads)
      .filter((t) => t.hidden_at === undefined)
      .map((t) => t.agent),
  )
  return harnesses
    .filter((h) => {
      if (!h.supports_usage) return false
      const u = usage[h.kind]
      return activeWindows(u, now).length > 0 || !!u?.error || u !== undefined || usedAgents.has(h.kind)
    })
    .map((h) => ({ agent: h.kind, name: h.name }))
}

export const windowPct = (w: { used_pct?: number; blocked: boolean }) =>
  w.blocked ? 100 : Math.min(100, Math.max(0, Math.round(w.used_pct ?? 0)))

const runsOutIn = (w: UsageWindow, now: number) => windowPace(w, now)?.runsOutIn

export type LimitTone = 'bad' | 'warn' | 'plain'

export const limitTone = (w: UsageWindow, now = Date.now()): LimitTone =>
  w.blocked ? 'bad' : runsOutIn(w, now) !== undefined ? 'warn' : 'plain'

type Span = { head: string; ms: number }

export function windowSpan(w: UsageWindow, now = Date.now()): Span | undefined {
  const ms = windowDurationMs(w.key, w.resets_at ?? now, w.label)
  if (!ms) return undefined
  if (ms < DAY_MS) return { head: `${Math.round(ms / HOUR_MS)}-hour`, ms }
  const days = Math.round(ms / DAY_MS)
  if (days === 1) return { head: 'Day', ms }
  if (days === 7) return { head: 'Week', ms }
  if (days >= 28 && days <= 31) return { head: 'Month', ms: 30 * DAY_MS }
  return { head: `${days}-day`, ms }
}

export function windowPool(label: string): string {
  const dot = label.indexOf(' · ')
  if (dot > 0) return label.slice(0, dot)
  const named = label.match(/\(([^)]+)\)$/)
  if (named) return named[1]
  return /^(\d+-(?:hour|day)|daily|weekly|monthly|primary|secondary|quota|limit)$/i.test(label) ? '' : label
}

function windowName(w: UsageWindow, pools: number, now: number): string {
  const head = windowSpan(w, now)?.head
  const span = !head ? 'limit' : /^\d/.test(head) ? `${head} limit` : head.toLowerCase()
  const pool = pools > 1 ? windowPool(w.label) : ''
  const name = pool ? `${pool} ${span}` : span
  return name[0].toUpperCase() + name.slice(1)
}

function back(at: number | undefined, now: number): string {
  if (at === undefined) return ''
  const d = new Date(at)
  if (at - now < DAY_MS) return `, back at ${d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`
  if (at - now < 7 * DAY_MS) return `, back ${d.toLocaleDateString([], { weekday: 'long' })}`
  return `, back ${d.toLocaleDateString([], { month: 'short', day: 'numeric' })}`
}

function roughly(ms: number): string {
  if (ms >= DAY_MS || ms < 3 * HOUR_MS) return within(ms)
  return `${Math.round(ms / HOUR_MS)}h`
}

export function limitVerdict(windows: UsageWindow[], now = Date.now()): { tone: LimitTone; text: string } {
  const pools = new Set(windows.map((w) => windowPool(w.label))).size
  const general = (w: UsageWindow) => (windowPool(w.label) === '' ? 1 : 0)
  const blocked = windows
    .filter((w) => w.blocked)
    .sort((a, b) => general(b) - general(a) || (b.resets_at ?? Infinity) - (a.resets_at ?? Infinity))[0]
  if (blocked) return { tone: 'bad', text: `${windowName(blocked, pools, now)} used up${back(blocked.resets_at, now)}` }
  const lockout = (w: UsageWindow) => (w.resets_at ?? now) - now - (runsOutIn(w, now) ?? 0)
  const next = windows.filter((w) => runsOutIn(w, now) !== undefined).sort((a, b) => general(b) - general(a) || lockout(b) - lockout(a))[0]
  if (!next) return { tone: 'plain', text: 'On track' }
  return {
    tone: 'warn',
    text: `${windowName(next, pools, now)} runs out in about ${roughly(runsOutIn(next, now)!)}${back(next.resets_at, now)}`,
  }
}

export type LimitPool = { name: string; cells: Record<string, UsageWindow> }

export function limitPools(windows: UsageWindow[], now = Date.now()): LimitPool[] {
  const pools = new Map<string, LimitPool>()
  for (const w of windows) {
    const head = windowSpan(w, now)?.head
    if (!head) continue
    const name = windowPool(w.label)
    const pool = pools.get(name) ?? { name, cells: {} }
    pools.set(name, pool)
    if (!(head in pool.cells) || windowPct(w) > windowPct(pool.cells[head])) pool.cells[head] = w
  }
  const all = [...pools.values()].sort((a, b) => Number(a.name !== '') - Number(b.name !== ''))
  return all.length === 1 ? [{ ...all[0], name: '' }] : all
}

export function limitColumns(windows: UsageWindow[], now = Date.now()): string[] {
  const spans = new Map<string, number>()
  for (const w of windows) {
    const span = windowSpan(w, now)
    if (span) spans.set(span.head, span.ms)
  }
  return [...spans].sort((a, b) => a[1] - b[1]).map(([head]) => head)
}

export function limitedNow(usage: AgentUsage | undefined, now = Date.now()): boolean {
  return activeWindows(usage, now).some((w) => w.blocked)
}

export function formatReset(resetsAt: number, now = Date.now()): string {
  const diff = resetsAt - now
  if (diff <= 0) return 'Resetting'
  const clock =
    diff < DAY_MS
      ? new Date(resetsAt).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
      : new Date(resetsAt).toLocaleString([], { weekday: 'short', hour: 'numeric', minute: '2-digit' })
  return `Resets in ${diff < 60_000 ? 'under a minute' : within(diff)} · ${clock}`
}

export function formatUpdatedAgo(updatedAt: number, now = Date.now()): string {
  if (updatedAt <= 0) return 'Not checked yet'
  const s = Math.max(0, Math.round((now - updatedAt) / 1000))
  if (s < 30) return 'Updated just now'
  if (s < 60) return `Updated ${s}s ago`
  return `Updated ${ago(updatedAt)} ago`
}
