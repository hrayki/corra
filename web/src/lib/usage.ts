import { ago } from './format.ts'
import type { AgentKind } from '../proto/AgentKind.ts'
import type { AgentUsage } from '../proto/AgentUsage.ts'
import type { UsageWindow } from '../proto/UsageWindow.ts'

const HOUR_MS = 3600_000
const DAY_MS = 24 * HOUR_MS

export type UsagePace = {
  elapsedPct: number
  deltaPts: number
  status: 'under' | 'on_track' | 'over'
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
  if (w.blocked || elapsed < 5 * 60_000 || (used < 1 && elapsedPct < 10)) return pace
  const projected = (used / elapsed) * duration
  if (projected < 100) return { ...pace, text: `On pace for ${Math.min(99, Math.round(projected))}% by the reset` }
  const left = ((100 - used) / used) * elapsed
  return { ...pace, text: `On pace to reach the limit in ${within(left)}` }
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

export type WindowTone = 'bad' | 'warn' | 'plain'

export const windowPct = (w: { used_pct?: number; blocked: boolean }) =>
  w.blocked ? 100 : Math.min(100, Math.max(0, Math.round(w.used_pct ?? 0)))

export function windowTone(w: { used_pct?: number; blocked: boolean }): WindowTone {
  const pct = windowPct(w)
  return w.blocked || pct >= 90 ? 'bad' : pct >= 70 ? 'warn' : 'plain'
}

export const windowValue = (w: { used_pct?: number; blocked: boolean }) =>
  w.blocked ? 'Limited' : w.used_pct !== undefined ? `${windowPct(w)}%` : '—'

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
