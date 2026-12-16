import type { AgentKind } from '../proto/AgentKind'
import type { AgentPick } from '../proto/AgentPick'
import type { AgentUsage } from '../proto/AgentUsage'
import type { BackgroundWork } from '../proto/BackgroundWork'
import type { ChatgptSignIn } from '../proto/ChatgptSignIn'
import type { ClaudeSignIn } from '../proto/ClaudeSignIn'
import type { GithubSignIn } from '../proto/GithubSignIn'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { HubSettings } from '../proto/HubSettings'
import type { HubToApp } from '../proto/HubToApp'
import type { InputPart } from '../proto/InputPart'
import type { Machine } from '../proto/Machine'
import type { Project } from '../proto/Project'
import type { ProviderInfo } from '../proto/ProviderInfo'
import type { Queued } from '../proto/Queued'
import type { SetupLog } from '../proto/SetupLog'
import type { StoredEvent } from '../proto/StoredEvent'
import type { Thread } from '../proto/Thread'
import type { ConnState } from './conn'
import { computerProject, mergeSources, withLocal, type SourceSnapshot } from './dual.ts'
import { apply, applyDelta, emptyView, type ThreadView } from './timeline.ts'

export type HubPhase = 'unset' | 'checking' | 'unreachable' | 'signin' | 'open'

export type Source = 'hub' | 'local'

export type LocalRunner = {
  connected: boolean
  unsynced: number
  hubUrl: string
  machine: string | null
  project: string | null
  threads: Record<string, true>
}

export type ReminderItem = { id: string; at: number; message: string; created_at: number }

export type LiveStatus = {
  context?: { used_tokens: number; window_tokens?: number }
  background?: number
  agents?: string[]
  work?: BackgroundWork[]
  continue_at?: number
  continue_off?: boolean
  reminders?: ReminderItem[]
}

export type DraftRestore = { texts: string[]; replace: boolean }

export type Pending = { id: number; parts: InputPart[]; queued: boolean; client?: string }

export type State = {
  hub: HubPhase
  offline: boolean
  setupOpen: boolean
  conn: ConnState | 'none'
  connDown: boolean
  hubLoaded: boolean
  hubSynced: boolean
  hubFailed: boolean
  localLoaded: boolean
  local: LocalRunner
  sources: { hub: SourceSnapshot | null; local: SourceSnapshot | null }
  projects: Record<string, Project>
  projectStatus: Record<string, { stage?: string; setup?: SetupLog }>
  machines: Record<string, Machine>
  threads: Record<string, Thread>
  views: Record<string, ThreadView>
  loading: Record<string, boolean>
  earlier: Record<string, number | null>
  live: Record<string, LiveStatus>
  queues: Record<string, Queued[]>
  usage: Partial<Record<AgentKind, AgentUsage>>
  working: Record<string, { agents: number; commands: number; since?: number }>
  sent: Record<string, number>
  hubUpdate: { version?: string; changes?: string } | null
  github: GithubSignIn | null
  chatgpt: ChatgptSignIn | null
  claude: ClaudeSignIn | null
  settings: HubSettings | null
  picks: Partial<Record<AgentKind, AgentPick>>
  providers: ProviderInfo[]
  harnesses: HarnessInfo[]
  pending: Record<string, Pending[]>
  restore: Record<string, DraftRestore | undefined>
}

export function initialState(): State {
  return {
    hub: 'checking',
    offline: false,
    setupOpen: false,
    conn: 'none',
    connDown: false,
    hubLoaded: false,
    hubSynced: false,
    hubFailed: false,
    localLoaded: false,
    local: { connected: false, unsynced: 0, hubUrl: '', machine: null, project: null, threads: {} },
    sources: { hub: null, local: null },
    projects: {},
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
    sent: {},
    hubUpdate: null,
    github: null,
    chatgpt: null,
    claude: null,
    settings: null,
    picks: {},
    providers: [],
    harnesses: [],
    pending: {},
    restore: {},
  }
}

export type StateMessage = Exclude<HubToApp, { t: 'events' | 'window' | 'reset' | 'notify' | 'term_output' | 'term_exit' | 'reply' }>

export function isLocalThread(s: State, id: string): boolean {
  if (s.local.threads[id]) return true
  return !!(s.local.machine && s.threads[id]?.machine === s.local.machine)
}

export function isLocalProject(s: State, id: string): boolean {
  if (s.local.project && id === s.local.project) return true
  return !!(s.local.machine && s.projects[id]?.default_machine === s.local.machine)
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
    ...t,
  })
}

function upsert(list: Thread[], t: Thread) {
  const i = list.findIndex((x) => x.id === t.id)
  if (i >= 0) list[i] = t
  else list.push(t)
}

function remerge(s: State, source: Source, fresh: boolean) {
  const merged = mergeSources(s.sources.hub, s.sources.local)
  s.local.machine = merged.localMachineId
  s.local.project = merged.localProjectId
  s.local.threads = Object.fromEntries([...merged.localThreadIds].map((id) => [id, true as const]))
  const projects = new Set(merged.projects.map((p) => p.id))
  const threads = new Set(merged.threads.map((t) => t.id))
  for (const k of Object.keys(s.projects)) delete s.projects[k]
  for (const k of Object.keys(s.projectStatus)) if (!projects.has(k)) delete s.projectStatus[k]
  for (const k of Object.keys(s.machines)) delete s.machines[k]
  if (fresh) {
    for (const k of Object.keys(s.working)) delete s.working[k]
    for (const k of Object.keys(s.sent)) delete s.sent[k]
  }
  for (const k of Object.keys(s.threads)) if (!threads.has(k)) delete s.threads[k]
  for (const p of merged.projects) s.projects[p.id] = p
  for (const m of merged.machines) s.machines[m.id] = m
  if (source === 'hub') s.hubLoaded = true
  else s.localLoaded = true
  for (const t of merged.threads) putThread(s, t)
}

function setPicks(s: State, picks: AgentPick[]) {
  s.picks = Object.fromEntries(picks.map((p) => [p.agent, p]))
}

export const textOf = (parts: InputPart[]) =>
  parts
    .filter((p) => p.type === 'text')
    .map((p) => (p.type === 'text' ? p.text : ''))
    .join('\n')

export function restoreDraft(s: State, thread: string, texts: string[], replace = false) {
  const clean = texts.filter((x) => x.trim())
  if (!clean.length) return
  const prev = s.restore[thread]
  s.restore[thread] = replace || !prev ? { texts: clean, replace } : { texts: [...prev.texts, ...clean], replace: prev.replace }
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
    projectStatus?: Record<string, { stage?: string; setup?: SetupLog }>
  },
) {
  if (s.hubLoaded) return
  reduce(s, snapshot, 'hub')
  s.hubSynced = false
  if (extras?.sent) for (const [k, v] of Object.entries(extras.sent)) s.sent[k] = v
  if (extras?.usage) for (const u of Object.values(extras.usage)) if (u) merge(s.usage, u.agent, u)
  if (extras?.projectStatus) for (const [k, v] of Object.entries(extras.projectStatus)) merge(s.projectStatus, k, v)
}

export function reduce(s: State, m: StateMessage, source: Source) {
  switch (m.t) {
    case 'snapshot': {
      const snap = { projects: [...m.projects], machines: [...m.machines], threads: [...m.threads] }
      if (source === 'hub') {
        s.sources.hub = snap
        s.hubSynced = true
        remerge(s, 'hub', true)
        if (m.settings) s.settings = m.settings
        s.providers = m.providers
        setPicks(s, m.picks)
        if (m.harnesses?.length) s.harnesses = m.harnesses
      } else {
        s.sources.local = snap
        if (m.local) s.local.unsynced = m.local.unsynced_events
        s.local.hubUrl = m.local?.hub_url ?? ''
        s.local.connected = true
        remerge(s, 'local', false)
        if (!s.sources.hub && m.providers.length) s.providers = m.providers
        if (!s.sources.hub && m.harnesses?.length) s.harnesses = m.harnesses
      }
      return
    }
    case 'project':
      if (source === 'hub' && s.sources.hub)
        s.sources.hub.projects = [...s.sources.hub.projects.filter((p) => p.id !== m.project.id), m.project]
      merge(s.projects, m.project.id, m.project)
      return
    case 'project_removed':
      if (source === 'hub' && s.sources.hub) s.sources.hub.projects = s.sources.hub.projects.filter((p) => p.id !== m.project)
      delete s.projects[m.project]
      delete s.projectStatus[m.project]
      return
    case 'project_status':
      merge(s.projectStatus, m.project, { stage: m.stage, setup: m.setup })
      return
    case 'machine':
      if (source === 'hub' && s.sources.hub)
        s.sources.hub.machines = [...s.sources.hub.machines.filter((x) => x.id !== m.machine.id), m.machine]
      else if (source === 'local' && s.sources.local) s.sources.local.machines = [m.machine]
      merge(
        s.machines,
        m.machine.id,
        source === 'hub' && s.local.machine === m.machine.id && s.local.connected ? { ...m.machine, status: 'connected' } : m.machine,
      )
      return
    case 'thread':
      if (source === 'local') {
        s.local.threads[m.thread.id] = true
        if (s.sources.local) upsert(s.sources.local.threads, m.thread)
        const hubProject = computerProject(
          Object.values(s.projects).filter((p) => p.id !== s.local.project),
          s.local.machine,
        )
        putThread(s, { ...m.thread, project: s.threads[m.thread.id]?.project ?? hubProject?.id ?? m.thread.project })
      } else {
        if (s.sources.hub) upsert(s.sources.hub.threads, m.thread)
        const local = s.local.connected ? s.sources.local?.threads.find((t) => t.id === m.thread.id) : undefined
        putThread(s, local ? withLocal(m.thread, local) : m.thread)
      }
      return
    case 'thread_removed':
      if (source === 'local') {
        delete s.local.threads[m.thread]
        if (s.sources.local) s.sources.local.threads = s.sources.local.threads.filter((t) => t.id !== m.thread)
      } else if (s.sources.hub) {
        s.sources.hub.threads = s.sources.hub.threads.filter((t) => t.id !== m.thread)
      }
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
      return
    case 'settings':
      if (source === 'hub') s.settings = m.settings
      return
    case 'picks':
      if (source === 'hub') setPicks(s, m.picks)
      return
    case 'usage':
      merge(s.usage, m.usage.agent, m.usage)
      return
    case 'sent':
      s.sent[m.thread] = m.at
      return
    case 'working':
      if (m.agents || m.commands) s.working[m.thread] = { agents: m.agents, commands: m.commands, since: m.since }
      else delete s.working[m.thread]
      return
    case 'hub_update':
      s.hubUpdate = { version: m.version ?? undefined, changes: m.changes ?? undefined }
      return
    case 'github_auth':
      s.github = m.auth
      return
    case 'chatgpt_auth':
      s.chatgpt = m.auth
      return
    case 'claude_auth':
      s.claude = m.auth
      return
    case 'queue':
      s.queues[m.thread] = m.items
      s.pending[m.thread] = (s.pending[m.thread] ?? []).filter((p) => !p.queued)
      return
    case 'not_sent': {
      const p = s.pending[m.thread]?.find((x) => x.client === m.client_id)
      if (!p) return
      dropPending(s, m.thread, p.id)
      restoreDraft(s, m.thread, [textOf(p.parts)])
      return
    }
  }
}

export const userMessages = (events: StoredEvent[]) =>
  new Set(events.flatMap((e) => (e.kind === 'item_completed' && e.item.type === 'user_message' ? [e.item.id] : [])))

export function takeEvents(s: State, thread: string, seen: Set<string>, fresh: StoredEvent[]) {
  let arrived = 0
  for (const e of fresh)
    if (e.kind === 'item_completed' && e.item.type === 'user_message' && !seen.has(e.item.id)) {
      seen.add(e.item.id)
      arrived++
    }
  const pending = s.pending[thread]
  if (arrived && pending?.length) {
    const gone = new Set(
      pending
        .filter((p) => !p.queued)
        .slice(0, arrived)
        .map((p) => p.id),
    )
    s.pending[thread] = pending.filter((p) => !gone.has(p.id))
  }
  s.views[thread] ??= emptyView()
  for (const e of fresh) apply(s.views[thread], e)
}
