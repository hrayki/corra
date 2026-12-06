import { call, state } from './store'
import Cloud from 'lucide-solid/icons/cloud'
import Laptop from 'lucide-solid/icons/laptop'
import { paired } from './catalog'
import { ModalMono } from '../ui/bits'
import { agoText } from './format'
import type { Machine } from '../proto/Machine'
import type { MachineStatus } from '../proto/MachineStatus'
import type { Project } from '../proto/Project'

const WORD: Partial<Record<MachineStatus, string>> = {
  connected: 'Awake',
  asleep: 'Asleep',
  creating: 'Starting',
  offline: 'Not answering',
  failed: 'Failed',
  destroying: 'Being removed',
}

export const machineWord = (m: Machine) => (m.sleeping ? 'Going to sleep' : (WORD[m.status] ?? m.status))

export function machineLook(m: Machine) {
  return {
    word: machineWord(m),
    icon: paired(m.provider) ? Laptop : m.provider === 'modal' ? ModalMono : Cloud,
    tone: m.status === 'connected' && !m.sleeping ? 'text-ok' : m.status === 'failed' ? 'text-bad' : 'text-mute',
  }
}

export const seenAgo = (ts: number) => `seen ${agoText(ts)}`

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
