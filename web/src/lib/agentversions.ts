import type { Machine } from '../proto/Machine'

const NAME = { claude: 'Claude Code', antigravity: 'Antigravity' } as const

export type AgentVersion = { name: string; note?: string; failed?: boolean; title?: string }

export function agentVersions(m: Machine): AgentVersion[] {
  const awake = m.status === 'connected'
  return (m.info?.agents ?? []).flatMap((a): AgentVersion[] => {
    const u = a.update
    const name = a.version ? `${NAME[a.kind]} ${a.version}` : NAME[a.kind]
    if (u?.state === 'failed') return [{ name, note: a.version ? 'update failed' : 'install failed', failed: true, title: u.error }]
    if (!a.version) return []
    if (u?.state === 'updating' && awake) return [{ name, note: `updating to ${u.to}` }]
    if (u?.state === 'outdated') return [{ name, note: `${u.latest} is out`, title: "Installed outside corra, so corra doesn't update it" }]
    return [{ name }]
  })
}
