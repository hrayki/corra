import type { AgentKind } from '../proto/AgentKind'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { Machine } from '../proto/Machine'

export type AgentChange = {
  key: string
  machine: string
  on: string
  agent: AgentKind
  name: string
  from?: string
  to?: string
  state: 'ready' | 'updating' | 'failed' | 'away'
  alone: boolean
  error?: string
}

export function newerAgent(a: string, b: string): boolean {
  const parts = (v: string) => v.split(/[-+]/)[0].split('.').map(Number)
  const [x, y] = [parts(a), parts(b)]
  if (x.some(Number.isNaN)) return false
  if (y.some(Number.isNaN)) return true
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0)
    if (d) return d > 0
  }
  return false
}

export const keepsAgents = (m: Machine) => m.status === 'connected' || m.status === 'asleep' || m.status === 'offline'

export function latestAgents(machines: Machine[]): Partial<Record<AgentKind, string>> {
  const out: Partial<Record<AgentKind, string>> = {}
  for (const a of machines.flatMap((m) => m.info?.agents ?? [])) {
    if (a.latest && (!out[a.kind] || newerAgent(a.latest, out[a.kind]!))) out[a.kind] = a.latest
  }
  return out
}

export function agentChanges(machines: Machine[], harnesses: Pick<HarnessInfo, 'kind' | 'name'>[]): AgentChange[] {
  const latest = latestAgents(machines)
  return machines.filter(keepsAgents).flatMap((m) =>
    (m.info?.agents ?? []).flatMap((a): AgentChange[] => {
      const to = latest[a.kind]
      const base = {
        key: `${m.id}:${a.kind}`,
        machine: m.id,
        on: m.name,
        agent: a.kind,
        name: a.harness?.name ?? harnesses.find((h) => h.kind === a.kind)?.name ?? a.kind,
        from: a.version,
        alone: a.update?.state !== 'outdated',
      }
      if (a.version && to && !newerAgent(to, a.version)) return []
      if (m.status !== 'connected') return a.version && to ? [{ ...base, to, state: 'away' }] : []
      if (a.update?.state === 'updating') return [{ ...base, to: a.update.to, state: 'updating' }]
      if (a.update?.state === 'failed') return [{ ...base, to: a.update.to ?? to, state: 'failed', error: a.update.error }]
      return a.version && to ? [{ ...base, to, state: 'ready' }] : []
    }),
  )
}

export const wantsYou = (c: AgentChange) => c.state === 'failed' || (c.state === 'ready' && !c.alone)
