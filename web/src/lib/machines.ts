import { call, state } from './store'
import { paired } from './catalog'
import { agoText } from './format'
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

export const machineLook = (m: Machine) => LOOK[machineState(m)]

export const isAwake = (m: Machine) => machineState(m) === 'awake'

export const seenAgo = (ts: number) => `seen ${agoText(ts)}`

export function projectOf(thread: string): Project | undefined {
  const t = state.threads[thread]
  return t ? state.projects[t.project] : undefined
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

export type DirList = {
  path: string
  exists: boolean
  git: boolean
  parent: string | null
  home: string
  entries: { name: string; path: string; git: boolean }[]
}

export type ClaudeSession = { id: string; cwd: string; title: string; updated_at: number; size: number; project: string | null }

export const folders = (machine: string, path: string) => call<DirList>({ op: 'list_folders', machine, path })

export const claudeSessions = (machine: string) => call<ClaudeSession[]>({ op: 'claude_sessions', machine })

export const importSession = (machine: string, session: string, project?: string) =>
  call<{ thread: string; project: string }>({ op: 'import_session', machine, session, ...(project ? { project } : {}) })

export type PairingCode = { code: string; expires_in: number; hub_url: string; command: string }

export const createPairingCode = (name?: string) =>
  call<PairingCode>({ op: 'create_pairing_code', ...(name?.trim() ? { name: name.trim() } : {}) })

export const isPersonalMachine = (m: Machine) => paired(m.provider) && m.status !== 'destroyed'

export function personalMachineOf(t: Thread): Machine | undefined {
  const p = state.projects[t.project]
  if (p?.personal || (p && paired(p.provider))) {
    const id = t.machine ?? p.default_machine
    const m = id ? state.machines[id] : undefined
    if (m && isPersonalMachine(m)) return m
  }
  if (t.machine) {
    const m = state.machines[t.machine]
    if (m && isPersonalMachine(m)) return m
  }
  return undefined
}

export function folderBasename(cwd: string | undefined): string {
  if (!cwd) return ''
  const trimmed = cwd.trim().replace(/\/+$/, '')
  if (!trimmed || trimmed === '~' || trimmed === '.') return '~'
  const parts = trimmed.split('/')
  return parts[parts.length - 1] || trimmed
}

export function threadFolderLabel(t: Thread, fallbackProject?: string): string {
  const p = state.projects[t.project]
  const base = folderBasename(t.cwd)
  if (base && base !== '~') return base
  if (p && !p.personal && p.name) return p.name
  return base || fallbackProject || ''
}

export function recentMachineFolders(machineId: string): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  const list = Object.values(state.threads)
    .filter((t) => !t.hidden_at && personalMachineOf(t)?.id === machineId && t.cwd.trim())
    .sort((a, b) => b.updated_at - a.updated_at)
  for (const t of list) {
    const c = t.cwd.trim()
    if (!seen.has(c)) {
      seen.add(c)
      out.push(c)
    }
  }
  return out
}
