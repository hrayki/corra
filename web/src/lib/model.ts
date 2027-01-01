import type { AccessCard } from '../proto/AccessCard'
import type { AgentChoices } from '../proto/AgentChoices'
import type { AgentAccount } from '../proto/AgentAccount'
import type { AgentKind } from '../proto/AgentKind'
import type { Server } from '../proto/Server'
import type { AgentPick } from '../proto/AgentPick'
import type { AgentUsage } from '../proto/AgentUsage'
import type { BackgroundWork } from '../proto/BackgroundWork'
import type { PlanSignIn } from '../proto/PlanSignIn'
import type { GithubSignIn } from '../proto/GithubSignIn'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { HubSettings } from '../proto/HubSettings'
import type { HubToApp } from '../proto/HubToApp'
import type { InputPart } from '../proto/InputPart'
import type { Machine } from '../proto/Machine'
import type { PhoneStatus } from '../proto/PhoneStatus'
import type { DeletedProject } from '../proto/DeletedProject'
import type { Project } from '../proto/Project'
import type { ProviderInfo } from '../proto/ProviderInfo'
import type { Speech } from '../proto/Speech.ts'
import type { Queued } from '../proto/Queued'
import type { SetupLog } from '../proto/SetupLog'
import type { StoredEvent } from '../proto/StoredEvent'
import type { Step } from '../proto/Step'
import type { Thread } from '../proto/Thread'
import type { ConnState } from './conn'
import { apply, applyDelta, emptyView, type ThreadView } from './timeline.ts'

export type HubPhase = 'unset' | 'checking' | 'unreachable' | 'signin' | 'open'

export type Connection = 'hub' | 'runner-linked' | 'runner-local' | null

export type LocalRunner = {
  connected: boolean
  hubConnected: boolean
  unsynced: number
  hubUrl: string
  machine: string | null
  project: string | null
  recentFolders: string[]
}

export type ReminderItem = { id: string; at: number; message: string; created_at: number; ci?: boolean }

export type LiveStatus = {
  context?: { used_tokens: number; window_tokens?: number } | null
  agent_since?: number
  background?: number
  agents?: string[]
  work?: BackgroundWork[]
  continue_at?: number
  continue_off?: boolean
  reminders?: ReminderItem[]
  access?: AccessCard[]
  starting?: string
}

export type DraftRestore = { parts: InputPart[][]; replace: boolean }

export type Pending = { id: number; parts: InputPart[]; queued: boolean; client: string; at: number; taken?: boolean }

export type State = {
  hub: HubPhase
  offline: boolean
  setupOpen: boolean
  connection: Connection
  conn: ConnState | 'none'
  connDown: boolean
  hubLoaded: boolean
  hubSynced: boolean
  hubFailed: boolean
  local: LocalRunner
  projects: Record<string, Project>
  deletedProjects: Record<string, DeletedProject>
  projectStatus: Record<string, { stage?: string; setups?: SetupLog[] }>
  machines: Record<string, Machine>
  threads: Record<string, Thread>
  views: Record<string, ThreadView>
  loading: Record<string, boolean>
  earlier: Record<string, number | null>
  live: Record<string, LiveStatus>
  queues: Record<string, Queued[]>
  usage: Partial<Record<AgentKind, AgentUsage>>
  working: Record<string, { agents: number; commands: number; since?: number }>
  doing: Record<string, Step>
  asks: Record<string, boolean>
  sent: Record<string, number>
  hubUpdate: { version?: string; changes?: string } | null
  github: GithubSignIn | null
  plans: Partial<Record<AgentKind, PlanSignIn>>
  settings: HubSettings | null
  picks: Partial<Record<AgentKind, AgentPick>>
  providers: ProviderInfo[]
  harnesses: HarnessInfo[]
  logins: AgentKind[]
  accounts: AgentAccount[]
  servers: Server[]
  choices: AgentChoices[]
  phone: PhoneStatus | null
  speech: Speech | null
  pending: Record<string, Pending[]>
  restore: Record<string, DraftRestore | undefined>
}

export function initialState(): State {
  return {
    hub: 'checking',
    offline: false,
    setupOpen: false,
    connection: null,
    conn: 'none',
    connDown: false,
    hubLoaded: false,
    hubSynced: false,
    hubFailed: false,
    local: { connected: false, hubConnected: false, unsynced: 0, hubUrl: '', machine: null, project: null, recentFolders: [] },
    projects: {},
    deletedProjects: {},
    projectStatus: {},
    machines: {},
    threads: {},
    views: {},
    loading: {},
    earlier: {},
    live: {},
    queues: {},
    usage: {},
    working: {},
    doing: {},
    asks: {},
    sent: {},
    hubUpdate: null,
    github: null,
    plans: {},
    settings: null,
    picks: {},
    providers: [],
    harnesses: [],
    logins: [],
    accounts: [],
    servers: [],
    choices: [],
    phone: null,
    speech: null,
    pending: {},
    restore: {},
  }
}

export type StateMessage = Exclude<
  HubToApp,
  {
    t:
      | 'events'
      | 'window'
      | 'reset'
      | 'env_vars'
      | 'notify'
      | 'term_output'
      | 'term_exit'
      | 'phone_video'
      | 'dictated'
      | 'phone_frame'
      | 'reply'
      | 'signed_out'
  }
>

export function isLocalThread(s: State, id: string): boolean {
  return !!(s.local.machine && s.threads[id]?.machine === s.local.machine)
}

export type ComputerLink =
  { kind: 'none' } | { kind: 'unknown' } | { kind: 'paired' } | { kind: 'unpaired' } | { kind: 'elsewhere'; hub: string }

export function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url.trim()
  }
}

export function computerLink(
  snapshot: { machines: Machine[] } | null,
  local: { machine: string | null; hubUrl: string },
  hubOrigin: string,
): ComputerLink {
  const id = local.machine
  if (!id) return { kind: 'none' }
  if (!snapshot) return { kind: 'unknown' }
  if (snapshot.machines.some((m) => m.id === id && m.status !== 'destroyed')) return { kind: 'paired' }
  const runnerHub = local.hubUrl.trim() ? hostOf(local.hubUrl.trim()) : ''
  if (runnerHub && runnerHub !== hostOf(hubOrigin)) return { kind: 'elsewhere', hub: runnerHub }
  return { kind: 'unpaired' }
}

function merge<K extends string, T extends object>(map: Partial<Record<K, T>>, key: K, value: T) {
  const cur = map[key]
  if (cur) Object.assign(cur, value)
  else map[key] = value
}

function putThread(s: State, t: Thread) {
  merge(s.threads, t.id, {
    machine: undefined,
    session_id: undefined,
    pinned_at: undefined,
    settled_at: undefined,
    hidden_at: undefined,
    started_by: undefined,
    started_in: undefined,
    worktree: undefined,
    ...t,
  })
}

type OptionalKey<T> = { [K in keyof T]-?: undefined extends T[K] ? K : never }[keyof T]

const NO_MACHINE_EXTRAS: Record<OptionalKey<Machine>, undefined> = {
  kind: undefined,
  project: undefined,
  disk_gb: undefined,
  info: undefined,
  last_seen: undefined,
  expires_at: undefined,
  updating: undefined,
  agents_wanted: undefined,
  outside: undefined,
  trouble: undefined,
}

function putMachine(s: State, m: Machine) {
  merge(s.machines, m.id, connectedMachine(s, { ...NO_MACHINE_EXTRAS, ...m }))
}

function putUsage(s: State, u: AgentUsage) {
  merge(s.usage, u.agent, { error: undefined, ...u })
}

function cleanProject(p: Project): Project {
  return {
    ...p,
    icon: p.icon ?? undefined,
    default_machine: p.default_machine ?? undefined,
    computer: p.computer ?? undefined,
    kind: p.kind ?? undefined,
    path: p.path ?? undefined,
    size_chosen: p.size_chosen,
    disk_gb: p.disk_gb,
    script_by: p.script_by,
  }
}

export function putProject(s: State, p: Project) {
  const next = cleanProject(p)
  const cur = s.projects[p.id]
  if (cur) Object.assign(cur, next)
  else s.projects[p.id] = next
}

function connectedMachine(s: State, m: Machine): Machine {
  return s.connection !== 'hub' && s.local.connected && s.local.machine === m.id ? { ...m, status: 'connected' } : m
}

function setPicks(s: State, picks: AgentPick[]) {
  s.picks = Object.fromEntries(picks.map((p) => [p.agent, p]))
}

export const textOf = (parts: InputPart[]) =>
  parts
    .filter((p) => p.type === 'text')
    .map((p) => (p.type === 'text' ? p.text : ''))
    .join('\n')

const hasParts = (parts: InputPart[]) => parts.some((p) => (p.type === 'text' ? !!p.text.trim() : p.type !== 'dictated'))

export function restoreDraft(s: State, thread: string, parts: InputPart[][], replace = false) {
  const clean = parts.filter(hasParts)
  if (!clean.length) return
  const prev = s.restore[thread]
  s.restore[thread] = replace || !prev ? { parts: clean, replace } : { parts: [...prev.parts, ...clean], replace: prev.replace }
}

export function turnToStop(s: State, thread: string): string | undefined {
  const open = s.views[thread]?.turns.at(-1)
  if (open && !open.outcome) return open.id
  return s.pending[thread]?.find((p) => !p.queued)?.client
}

export function takeBack(s: State, thread: string, unsent: Queued[]) {
  const back = new Set(unsent.map((q) => q.id))
  s.pending[thread] = (s.pending[thread] ?? []).filter((p) => !back.has(p.client))
  restoreDraft(
    s,
    thread,
    unsent.map((q) => q.input),
  )
}

export function dropPending(s: State, thread: string, id: number) {
  s.pending[thread] = (s.pending[thread] ?? []).filter((p) => p.id !== id)
}

export function hydrateSnapshot(
  s: State,
  snapshot: Extract<HubToApp, { t: 'snapshot' }>,
  extras?: {
    sent?: Record<string, number>
    usage?: Partial<Record<AgentKind, AgentUsage>>
    projectStatus?: Record<string, { stage?: string; setups?: SetupLog[] }>
  },
) {
  if (s.hubLoaded) return
  reduce(s, snapshot)
  s.hubSynced = false
  if (extras?.sent) for (const [k, v] of Object.entries(extras.sent)) s.sent[k] = v
  if (extras?.usage) for (const u of Object.values(extras.usage)) if (u) putUsage(s, u)
  if (extras?.projectStatus) for (const [k, v] of Object.entries(extras.projectStatus)) merge(s.projectStatus, k, v)
}

function forgetAllBut(s: State, m: Extract<HubToApp, { t: 'snapshot' }>) {
  for (const k of Object.keys(s.projects)) delete s.projects[k]
  for (const k of Object.keys(s.deletedProjects)) delete s.deletedProjects[k]
  for (const k of Object.keys(s.projectStatus)) delete s.projectStatus[k]
  for (const k of Object.keys(s.machines)) delete s.machines[k]
  for (const k of Object.keys(s.threads)) delete s.threads[k]
  for (const k of Object.keys(s.working)) delete s.working[k]
  for (const k of Object.keys(s.doing)) delete s.doing[k]
  for (const k of Object.keys(s.asks)) delete s.asks[k]
  const here = new Set(m.threads.map((t) => t.id))
  for (const k of Object.keys(s.sent)) if (!here.has(k)) delete s.sent[k]
}

export function reduce(s: State, m: StateMessage) {
  switch (m.t) {
    case 'snapshot': {
      const copy = !!m.local && !m.local.hub_connected
      const known = copy && s.hubLoaded
      s.hubSynced = true
      if (m.local) {
        s.local.connected = true
        s.local.hubConnected = m.local.hub_connected
        s.local.unsynced = m.local.unsynced_events
        s.local.hubUrl = m.local.hub_url
        s.local.machine = m.local.machine_id ?? null
        s.local.project = m.local.project_id ?? null
        s.local.recentFolders = m.local.recent_folders
      }
      if (!known) forgetAllBut(s, m)
      for (const p of m.projects) s.projects[p.id] = cleanProject(p)
      for (const p of m.deleted_projects ?? []) s.deletedProjects[p.id] = p
      for (const mc of m.machines) s.machines[mc.id] = connectedMachine(s, mc)
      for (const t of m.threads) putThread(s, t)
      Object.assign(s.sent, m.sent)
      s.hubLoaded = true
      if (known) return
      if (m.settings) s.settings = m.settings
      s.providers = m.providers
      setPicks(s, m.picks)
      if (m.harnesses?.length) s.harnesses = m.harnesses
      s.logins = m.logins ?? []
      s.accounts = m.accounts ?? []
      s.servers = m.servers ?? []
      if (m.choices?.length) s.choices = m.choices
      if (m.phone !== undefined) s.phone = m.phone
      if (m.speech !== undefined) s.speech = m.speech
      return
    }
    case 'project':
      putProject(s, m.project)
      return
    case 'project_removed':
      delete s.projects[m.project]
      delete s.projectStatus[m.project]
      if (m.kept) s.deletedProjects[m.project] = m.kept
      return
    case 'project_status':
      merge(s.projectStatus, m.project, { stage: m.stage, setups: m.setups })
      return
    case 'machine':
      putMachine(s, m.machine)
      return
    case 'thread':
      putThread(s, m.thread)
      return
    case 'thread_removed':
      delete s.threads[m.thread]
      return
    case 'delta': {
      const d = m.delta
      s.views[d.thread] ??= emptyView()
      applyDelta(s.views[d.thread], d.turn, d.item, d.parent ?? undefined, d.delta)
      return
    }
    case 'status':
      merge(s.live, m.thread, m.status as LiveStatus)
      if (s.live[m.thread]!.context === null) delete s.live[m.thread]!.context
      return
    case 'settings':
      s.settings = m.settings
      return
    case 'picks':
      setPicks(s, m.picks)
      return
    case 'servers':
      s.servers = m.servers
      return
    case 'accounts':
      s.accounts = m.accounts
      return
    case 'logins':
      s.logins = m.logins
      return
    case 'choices':
      s.choices = m.choices
      return
    case 'usage':
      putUsage(s, m.usage)
      return
    case 'sent':
      s.sent[m.thread] = m.at
      return
    case 'asks_access':
      if (m.asks) s.asks[m.thread] = true
      else delete s.asks[m.thread]
      return
    case 'working':
      if (m.agents || m.commands) s.working[m.thread] = { agents: m.agents, commands: m.commands, since: m.since }
      else delete s.working[m.thread]
      return
    case 'doing':
      if (m.step) s.doing[m.thread] = m.step
      else delete s.doing[m.thread]
      return
    case 'hub_update':
      s.hubUpdate = { version: m.version ?? undefined, changes: m.changes ?? undefined }
      return
    case 'github_auth':
      s.github = m.auth
      return
    case 'plan_auth':
      s.plans[m.agent] = m.auth
      return
    case 'speech':
      s.speech = m.speech
      return
    case 'phone_status':
      s.phone = m.status
      return
    case 'queue':
      s.queues[m.thread] = m.items
      s.pending[m.thread] = (s.pending[m.thread] ?? []).filter((p) => !p.queued || !m.items.some((q) => q.id === p.client))
      return
    case 'taken_back':
      s.pending[m.thread] = (s.pending[m.thread] ?? []).filter((p) => !m.messages.includes(p.client))
      return
    case 'not_sent': {
      const p = s.pending[m.thread]?.find((x) => x.client === m.client_id)
      const q = s.queues[m.thread]?.find((x) => x.id === m.client_id)
      const parts = p?.parts ?? q?.input ?? (m.input?.length ? m.input : undefined)
      if (!parts) return
      if (p) dropPending(s, m.thread, p.id)
      if (q) s.queues[m.thread] = (s.queues[m.thread] ?? []).filter((x) => x.id !== m.client_id)
      restoreDraft(s, m.thread, [parts])
      return
    }
  }
}

const confirmedBy = (e: StoredEvent) =>
  e.kind === 'turn_started' ? e.turn : e.kind === 'item_completed' && e.item.type === 'user_message' ? e.item.id.replace(/:input$/, '') : ''

export function settlePending(s: State, thread: string, id: number, queued: boolean, events: StoredEvent[]) {
  const sent = s.pending[thread]?.find((p) => p.id === id)
  if (!sent) return
  if (queued || events.some((e) => confirmedBy(e) === sent.client)) dropPending(s, thread, id)
  else Object.assign(sent, { queued: false, taken: true })
}

export const takenBy = (s: State, thread: string) => (s.pending[thread] ?? []).filter((p) => p.taken).map((p) => p.client)

export function restoreLost(s: State, thread: string, clients: string[]) {
  const lost = (s.pending[thread] ?? []).filter((p) => clients.includes(p.client))
  if (!lost.length) return
  s.pending[thread] = s.pending[thread].filter((p) => !lost.includes(p))
  restoreDraft(
    s,
    thread,
    lost.map((p) => p.parts),
  )
}

export function takeEvents(s: State, thread: string, fresh: StoredEvent[]) {
  if (s.pending[thread]?.length) {
    const confirmed = new Set(fresh.map(confirmedBy))
    s.pending[thread] = s.pending[thread].filter((p) => p.queued || !confirmed.has(p.client))
  }
  s.views[thread] ??= emptyView()
  for (const e of fresh) apply(s.views[thread], e)
}
