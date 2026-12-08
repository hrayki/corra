import type { Machine } from '../proto/Machine'
import type { HarnessInfo } from '../proto/HarnessInfo'

export type AgentVersion = { name: string; note?: string; failed?: boolean; title?: string }

export function agentVersions(m: Machine, known: Pick<HarnessInfo, 'kind' | 'name'>[] = []): AgentVersion[] {
  const awake = m.status === 'connected'
  return (m.info?.agents ?? []).flatMap((a): AgentVersion[] => {
    const u = a.update
    const label = a.harness?.name ?? known.find((h) => h.kind === a.kind)?.name ?? a.kind
    const name = a.version ? `${label} ${a.version}` : label
    if (u?.state === 'failed') return [{ name, note: a.version ? 'update failed' : 'install failed', failed: true, title: u.error }]
    if (!a.version) return []
    if (u?.state === 'updating' && awake) return [{ name, note: `updating to ${u.to}` }]
    if (u?.state === 'outdated') return [{ name, note: `${u.latest} is out`, title: "Installed outside corra, so corra doesn't update it" }]
    return [{ name }]
  })
}
