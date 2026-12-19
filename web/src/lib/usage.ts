import { ago } from './format.ts'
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

export function windowDurationMs(key: string, resetsAt: number): number | undefined {
  if (key === 'five_hour' || key.startsWith('five_hour_') || key.endsWith('-5h') || key === '5h') return 5 * HOUR_MS
  if (key === 'seven_day' || key.startsWith('seven_day_') || key.endsWith('-weekly') || key === '7d') return 7 * DAY_MS
  if (key === 'monthly' || key.endsWith('-monthly')) return resetsAt - monthBefore(resetsAt)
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
  const duration = windowDurationMs(w.key, w.resets_at)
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
