import { providerOf } from './catalog'
import type { Server } from '../proto/Server'
import type { ServerPlan } from '../proto/ServerPlan'

export type Host = { id: string; label: string; key: string; keysUrl: string }

export const HOSTS: Host[] = [
  { id: 'advin', label: 'Advin Servers', key: 'advin.token', keysUrl: 'https://console.advinservers.com/api-keys' },
  { id: 'digitalocean', label: 'DigitalOcean', key: 'digitalocean.token', keysUrl: 'https://cloud.digitalocean.com/account/api/tokens' },
  { id: 'hetzner', label: 'Hetzner', key: 'hetzner.token', keysUrl: 'https://console.hetzner.cloud' },
]

export const hostKey = (h: Host) => providerOf('server')?.credentials.find((c) => c.name === h.key)

const HOURS_A_MONTH = 672
const HOUR_MS = 3_600_000

export const money = (n: number, currency: string) =>
  new Intl.NumberFormat('en-US', { style: 'currency', currency, maximumFractionDigits: n % 1 ? 2 : 0 }).format(n)

export const anHour = (n: number, currency: string) =>
  `${new Intl.NumberFormat('en-US', { style: 'currency', currency, maximumFractionDigits: n < 0.1 ? 3 : 2 }).format(n)} an hour`

export function costBetween(price: { hourly: number; monthly: number }, from: number, to: number): number {
  const hours = Math.max(1, Math.ceil((to - from) / HOUR_MS))
  return Math.min(price.hourly * hours, price.monthly * Math.ceil(hours / HOURS_A_MONTH))
}

export const costSoFar = (s: Server, now: number) => {
  const r = s.rented
  return r && money(costBetween(r, s.created_at, now), r.currency)
}

export const costAtMost = (s: Server) => {
  const r = s.rented
  return r && s.by_agent && money(costBetween(r, s.created_at, s.by_agent.ends_at), r.currency)
}

const SHOWN = 5

export const usualPlan = (plans: ServerPlan[]) => plans.find((p) => p.cpus >= 4 && p.memory_gb >= 7) ?? plans[0]

export function shortList(plans: ServerPlan[], keep: string | undefined): ServerPlan[] {
  const roomy = plans.filter((p) => p.cpus >= 4)
  const some = (roomy.length ? roomy : plans).slice(0, SHOWN)
  const kept = plans.find((p) => p.id === keep)
  return !kept || some.includes(kept) ? some : [...some.slice(0, SHOWN - 1), kept].sort((a, b) => a.monthly - b.monthly)
}
