import type { HubVersion } from '../proto/HubVersion'
import type { UpdateState } from './bridge.ts'
import { ago } from './format.ts'
import type { Tone } from './status.ts'

const NAMED = /^(\d{4})\.(\d{2})\.(\d{2})-(\d{2})(\d{2})(\d{2})-([0-9a-f]{7,40})$/

type Semver = { core: [string, string, string]; pre: string[] }
type DateVersion = { stamp: string; id: string }

function validIdentifiers(s: string): boolean {
  return s.split('.').every((id) => /^[0-9A-Za-z-]+$/.test(id))
}

function numericId(s: string): boolean {
  return /^(0|[1-9][0-9]*)$/.test(s)
}

function parseSemver(v: string): Semver | null {
  if (!v.startsWith('v')) return null
  let rest = v.slice(1)
  const plus = rest.indexOf('+')
  if (plus !== -1) {
    if (!validIdentifiers(rest.slice(plus + 1))) return null
    rest = rest.slice(0, plus)
  }
  let pre: string[] = []
  const dash = rest.indexOf('-')
  if (dash !== -1) {
    const raw = rest.slice(dash + 1)
    if (!validIdentifiers(raw)) return null
    pre = raw.split('.')
    if (pre.some((id) => /^[0-9]+$/.test(id) && !numericId(id))) return null
    rest = rest.slice(0, dash)
  }
  const parts = rest.split('.')
  if (parts.length !== 3 || !parts.every(numericId)) return null
  const [major, minor, patch] = parts
  if (!major || !minor || !patch) return null
  return { core: [major, minor, patch], pre }
}

function numericCmp(a: string, b: string): number {
  if (a.length !== b.length) return a.length - b.length
  return a < b ? -1 : a > b ? 1 : 0
}

function compareSemver(a: Semver, b: Semver): number {
  for (let i = 0; i < 3; i++) {
    const order = numericCmp(a.core[i], b.core[i])
    if (order !== 0) return order
  }
  if (a.pre.length === 0 || b.pre.length === 0) {
    return a.pre.length === b.pre.length ? 0 : a.pre.length === 0 ? 1 : -1
  }
  const shared = Math.min(a.pre.length, b.pre.length)
  for (let i = 0; i < shared; i++) {
    const x = a.pre[i]
    const y = b.pre[i]
    const xn = /^[0-9]+$/.test(x)
    const yn = /^[0-9]+$/.test(y)
    const order = xn && yn ? numericCmp(x, y) : xn ? -1 : yn ? 1 : x < y ? -1 : x > y ? 1 : 0
    if (order !== 0) return order
  }
  return a.pre.length - b.pre.length
}

function parseDate(v: string): DateVersion | null {
  const m = NAMED.exec(v)
  if (!m) return null
  const [, y, mo, d, h, mi, s, id] = m
  return { stamp: `${y}${mo}${d}${h}${mi}${s}`, id }
}

export function isNewer(latest: string, current: string): boolean {
  const latestSemver = parseSemver(latest)
  if (latestSemver !== null) {
    if (current === 'dev') return true
    if (parseDate(current) !== null) return true
    const currentSemver = parseSemver(current)
    return currentSemver !== null && compareSemver(latestSemver, currentSemver) > 0
  }
  const built = parseDate(latest)
  if (built === null) return false
  if (current === 'dev') return true
  const now = parseDate(current)
  if (now === null) return false
  return built.stamp > now.stamp || (built.stamp === now.stamp && built.id > now.id)
}

export function versionName(
  v: string,
  now = Date.now(),
  timeZone?: string,
  locale: Intl.LocalesArgument = [],
): { when?: string; id?: string } {
  if (parseSemver(v) !== null) return { when: v }
  const m = NAMED.exec(v)
  if (!m) return {}
  const [, y, mo, d, h, mi, s, id] = m
  const at = new Date(Date.UTC(+y, +mo - 1, +d, +h, +mi, +s))
  const sameYear = new Date(now).getUTCFullYear() === at.getUTCFullYear()
  const when = at.toLocaleString(locale, {
    day: 'numeric',
    month: 'short',
    ...(sameYear ? {} : { year: 'numeric' }),
    hour: 'numeric',
    minute: '2-digit',
    timeZone,
  })
  return { when, id }
}

export const when = (ms: number) => (ago(ms) === 'now' ? 'just now' : `${ago(ms)} ago`)

export const failedUpdate = (i: HubVersion | null) => !!i?.managed && !!i.update && i.failed?.version === i.update

export type Standing = { tone: Tone; text: string }

export const named = (version: string) => versionName(version).when ?? version

export function hubStanding(i: HubVersion, checking: boolean): Standing {
  if (!i.managed) return { tone: 'ok', text: 'Updated by deploying it again' }
  if (failedUpdate(i)) return { tone: 'warn', text: 'Its last update failed' }
  if (i.update) return { tone: 'accent', text: `${named(i.update)} is available` }
  if (checking) return { tone: 'off', text: 'Checking for updates…' }
  if (i.check_error) return { tone: 'bad', text: "Couldn't check for updates" }
  if (i.trial && i.previous) return { tone: 'ok', text: 'Just updated' }
  if (!i.latest || !i.checked_at) return { tone: 'off', text: 'Not checked yet' }
  return { tone: 'ok', text: 'Up to date' }
}

export function appStanding(u: UpdateState | null): Standing {
  switch (u?.status) {
    case 'checking':
      return { tone: 'off', text: 'Checking for updates…' }
    case 'available':
      return { tone: 'accent', text: `${named(u.availableVersion ?? 'A new version')} is available` }
    case 'downloading':
      return { tone: 'accent', text: `Downloading the update… ${u.progressPct ?? 0}%` }
    case 'verifying':
      return { tone: 'accent', text: 'Checking the release signature…' }
    case 'restarting':
      return { tone: 'accent', text: 'Restarting Corra…' }
    case 'failed':
      return { tone: 'bad', text: `Couldn't get ${named(u.availableVersion ?? 'the update')}` }
    case 'error':
      return { tone: 'bad', text: "Couldn't check for updates" }
    case 'up_to_date':
      return { tone: 'ok', text: 'Up to date' }
    default:
      return { tone: 'off', text: 'Not checked yet' }
  }
}
