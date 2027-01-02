import { call } from './transport'
import { state } from './state'
import { paired } from './catalog'
import { agoText } from './format'
import { homeName, isManager } from './managers'
import type { AgentKind } from '../proto/AgentKind'
import type { Machine } from '../proto/Machine'
import type { MachineStatus } from '../proto/MachineStatus'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'
import type { Tone } from './status'

export type MachineState = 'awake' | 'dozing' | 'asleep' | 'starting' | 'away' | 'failed' | 'removing' | 'removed'

const STATE: Record<MachineStatus, MachineState> = {
  connected: 'awake',
  asleep: 'asleep',
  creating: 'starting',
  offline: 'away',
  failed: 'failed',
  destroying: 'removing',
  destroyed: 'removed',
}

export const machineState = (m: Machine): MachineState => (m.sleeping ? 'dozing' : STATE[m.status])

const LOOK: Record<MachineState, { word: string; tone: Tone }> = {
  awake: { word: 'Awake', tone: 'ok' },
  dozing: { word: 'Going to sleep', tone: 'off' },
  asleep: { word: 'Asleep', tone: 'off' },
  starting: { word: 'Starting', tone: 'off' },
  away: { word: 'Not answering', tone: 'off' },
  failed: { word: 'Failed', tone: 'bad' },
  removing: { word: 'Being removed', tone: 'off' },
  removed: { word: 'Removed', tone: 'off' },
}

export const machineLook = (m: Machine) => {
  const look = LOOK[machineState(m)]
  return m.status === 'offline' && !paired(m.provider) ? { ...look, tone: 'warn' as const } : look
}

export const isPhone = (m: Machine) => m.kind === 'android'

export function machineTitle(m: Machine): string {
  if (isPhone(m)) return 'Android phone'
  const of = m.project && !paired(m.provider) ? state.projects[m.project] : undefined
  const project = of?.trusted ? homeName(of.id) : of?.name
  if (!project) return m.name
  return m.ephemeral ? `${project} (temporary)` : project
}

export const isAwake = (m: Machine) => machineState(m) === 'awake'

export const temporaryInUse = (m: Machine) => m.ephemeral && m.status !== 'destroyed' && m.status !== 'destroying' && m.status !== 'failed'

export const seenAgo = (ts: number) => `seen ${agoText(ts)}`

export function projectOf(thread: string): Project | undefined {
  const t = state.threads[thread]
  return t ? state.projects[t.project] : undefined
}

export const projectLabel = (id: string): string | undefined =>
  state.projects[id]?.trusted ? 'Manager' : (state.projects[id] ?? state.deletedProjects[id])?.name

export function nowhereToRun(t: Thread): string | undefined {
  if (state.projects[t.project]) {
    const m = t.machine ? state.machines[t.machine] : undefined
    const removed = m && paired(m.provider) && (m.status === 'destroyed' || m.status === 'destroying')
    return removed ? `${m.name} was removed from Corra, so this ${isManager(t) ? 'manager' : 'thread'} has nowhere to run.` : undefined
  }
  const gone = state.deletedProjects[t.project]
  return gone && `${gone.name} was deleted, so this thread has nowhere to run.`
}

export function threadMachine(thread: string): Machine | undefined {
  const t = state.threads[thread]
  if (!t) return undefined
  const own = t.machine ? state.machines[t.machine] : undefined
  if (own) return own
  const p = state.projects[t.project]
  return p ? projectMachine(p) : undefined
}

export function machineAway(thread: string): boolean {
  return threadMachine(thread)?.status !== 'connected'
}

export function projectMachine(p: Project): Machine | undefined {
  if (paired(p.provider)) {
    const m = p.default_machine ? state.machines[p.default_machine] : undefined
    return m?.status === 'destroyed' ? undefined : m
  }
  return Object.values(state.machines)
    .filter((m) => m.project === p.id && m.status !== 'destroyed' && !m.ephemeral)
    .sort((a, b) => b.created_at - a.created_at)[0]
}

export const folders = (machine: string, path: string) => call({ op: 'list_folders', machine, path })

export const agentSignIn = (machine: string, agent: AgentKind) => call({ op: 'agent_sign_in', machine, agent })

export const finishAgentSignIn = (machine: string, attempt: string, code: string) =>
  call({ op: 'agent_finish_sign_in', machine, attempt, code })

export const cancelAgentSignIn = (machine: string, attempt: string) => call({ op: 'agent_cancel_sign_in', machine, attempt })

export const createPairingCode = (name?: string) => call({ op: 'create_pairing_code', ...(name?.trim() ? { name: name.trim() } : {}) })

export function projectFolder(p: Project): string {
  return p.path ?? `~/projects/${p.name}`
}

export function folderBasename(cwd: string | undefined): string {
  if (!cwd) return ''
  const trimmed = cwd.trim().replace(/\/+$/, '')
  if (!trimmed || trimmed === '~' || trimmed === '.') return '~'
  const parts = trimmed.split('/')
  return parts[parts.length - 1] || trimmed
}

export function tildePath(path: string, home: string | undefined): string {
  const root = home?.replace(/\/+$/, '')
  if (!root) return path
  return path === root ? '~' : path.startsWith(`${root}/`) ? `~${path.slice(root.length)}` : path
}

export function ownFolder(t: Thread): string | undefined {
  if (isManager(t)) return undefined
  if (t.worktree) return 'worktree'
  const p = state.projects[t.project]
  const cwd = t.cwd.trim().replace(/\/+$/, '')
  if (!cwd || (p && cwd === projectFolder(p).replace(/\/+$/, ''))) return undefined
  return folderBasename(cwd)
}

export function threadPlace(t: Thread): string {
  const name = projectLabel(t.project) ?? 'Other'
  const folder = ownFolder(t)
  return folder ? `${name} · ${folder}` : name
}

export function recentFolders(project: Project): string[] {
  const home = projectFolder(project)
  const seen = new Set<string>([home])
  const out: string[] = []
  const add = (raw: string) => {
    const c = raw.trim()
    if (c && !seen.has(c)) {
      seen.add(c)
      out.push(c)
    }
  }
  if (state.local.machine && projectMachine(project)?.id === state.local.machine) {
    for (const c of state.local.recentFolders) add(c)
  }
  const list = Object.values(state.threads)
    .filter((t) => !t.hidden_at && !t.worktree && t.project === project.id && t.cwd.trim())
    .sort((a, b) => b.updated_at - a.updated_at)
  for (const t of list) add(t.cwd)
  return out
}

export function diskText(m: Machine): string {
  const server = m.provider === 'server' ? state.servers.find((s) => s.id === m.kind) : undefined
  if (server) return server.facts ? `${Math.round(server.facts.disk_free_mb / 1024)} GB free on ${server.name}` : ''
  return m.info?.disk_used_mb ? `${(m.info.disk_used_mb / 1024).toFixed(1)} GB of disk used` : ''
}
