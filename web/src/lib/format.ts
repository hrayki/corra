export function ago(ms: number): string {
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000))
  if (s < 60) return 'now'
  const m = Math.round(s / 60)
  if (m < 60) return `${m}m`
  const h = Math.round(m / 60)
  if (h < 24) return `${h}h`
  const d = Math.round(h / 24)
  if (d < 30) return `${d}d`
  return `${Math.round(d / 30)}mo`
}

export function waited(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m`
  const h = Math.floor(m / 60)
  if (h < 24) return `${h}h`
  return `${Math.floor(h / 24)}d`
}

export function duration(ms: number): string {
  const s = Math.max(1, Math.round(ms / 1000))
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, '0')}s`
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, '0')}m`
}

export function shortPath(p: unknown, cwd?: string): string {
  let s = String(p ?? '')
  if (cwd && s === cwd) return `${s.slice(s.lastIndexOf('/') + 1)}/`
  if (cwd && s.startsWith(cwd + '/')) s = s.slice(cwd.length + 1)
  s = s.replace(/^\/(root|home\/[^/]+)\/projects\/[^/]+\//, '')
  return s
}

export function tokens(n: number): string {
  if (n >= 999_950_000) return `${(n / 1_000_000_000).toFixed(1)}B`
  if (n >= 999_500) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1000) return `${Math.round(n / 1000)}k`
  return String(n)
}

export function bytes(n: number): string {
  if (n < 1024) return `${n} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = n / 1024
  let i = 0
  while (v >= 1023.5 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v >= 100 ? Math.round(v) : v.toFixed(1)} ${units[i]}`
}

export function clock(ms: number, now = Date.now()): string {
  const time = { hour: 'numeric', minute: '2-digit' } as const
  const ahead = ms - now
  if (dayKey(ms) === dayKey(now) || (ahead > 0 && ahead <= 20 * 3600_000)) return timeOfDay(ms)
  if (ahead > 0 && ahead < 6 * 86_400_000) return new Date(ms).toLocaleString([], { weekday: 'short', ...time })
  return new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', ...time })
}

export function timeOfDay(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
}

export function fullTimestamp(ms: number): string {
  return new Date(ms).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })
}

export function dayKey(ms: number): string {
  const d = new Date(ms)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

export function dayLabel(ms: number, now = Date.now(), locale: Intl.LocalesArgument = []): string {
  const target = new Date(ms)
  const today = new Date(now)
  const startOf = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()
  const diffDays = Math.round((startOf(today) - startOf(target)) / 86_400_000)
  if (diffDays === 0) return 'Today'
  if (diffDays === 1) return 'Yesterday'
  return target.toLocaleDateString(locale, {
    month: 'short',
    day: 'numeric',
    ...(target.getFullYear() !== today.getFullYear() ? { year: 'numeric' } : {}),
  })
}

export function goneAfter(ms: number, now = Date.now()): string {
  if (ms <= now) return "It's about to be deleted for good."
  const day = new Date(ms)
  const year = day.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric'
  return `It's deleted for good after ${day.toLocaleDateString([], { month: 'long', day: 'numeric', year })}.`
}

export const agoText = (ms: number) => (ago(ms) === 'now' ? 'just now' : `${ago(ms)} ago`)

export const epochMs = (t: number) => (t < 1e12 ? t * 1000 : t)

export const minutesText = (n: number) => {
  const [count, unit] = n % 60 === 0 ? [n / 60, 'hour'] : [n, 'minute']
  return `${count} ${count === 1 ? unit : `${unit}s`}`
}

export const listed = (names: string[]) =>
  names.length < 2 ? (names[0] ?? '') : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`
