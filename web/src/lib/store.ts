import { batch, createSignal } from 'solid-js'
import type { GithubSignIn } from '../proto/GithubSignIn'
import type { Queued } from '../proto/Queued'
import type { InputPart } from '../proto/InputPart'
import { createStore, produce, reconcile } from 'solid-js/store'
import { authState, clearDeviceToken, deviceToken, hubOrigin, setHubOrigin } from './auth'
import { Conn, deviceQuery, type ConnState } from './conn'
import { desktop, localConnected, setHubConfigured, setLocalConnected, setLocalUnsynced } from './desktop'
import { computerLink, mergeSources, pickTransport, withLocal, type ComputerLink, type SourceSnapshot } from './dual'
import { checkBuild } from './version'
import { apply, applyDelta, buildView, emptyView, patchItemDetail, type ThreadView } from './timeline'
import type { ItemBody } from '../proto/ItemBody'
import type { Project } from '../proto/Project'
import type { Machine } from '../proto/Machine'
import type { Thread } from '../proto/Thread'
import type { Live } from './status'
import type { HubToApp } from '../proto/HubToApp'
import type { StoredEvent } from '../proto/StoredEvent'
import type { AppCall } from '../proto/AppCall'
import type { Found } from '../proto/Found'
import type { SetupLog } from '../proto/SetupLog'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentUsage } from '../proto/AgentUsage'
import type { ProviderInfo } from '../proto/ProviderInfo'
import type { AgentPick } from '../proto/AgentPick'
import type { AgentSettings } from '../proto/AgentSettings'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { BackgroundWork } from '../proto/BackgroundWork'
import { pickHarness } from './harness'

export type ProjectRuntimeStatus = {
  stage?: string
  setup?: SetupLog
}

export type ReminderItem = {
  id: string
  at: number
  message: string
  created_at: number
}

export type LiveStatus = {
  context?: { used_tokens: number; window_tokens?: number }
  background?: number
  agents?: string[]
  work?: BackgroundWork[]
  continue_at?: number
  continue_off?: boolean
  reminders?: ReminderItem[]
  rate_limit?: { rate_limit_info?: { unifiedWindows?: Record<string, { utilization: number; resetsAt: number; status: string }> } }
}

export type DraftRestore = {
  texts: string[]
  replace: boolean
}

type State = {
  boot: 'loading' | 'setup' | 'signin' | 'ready' | 'unreachable'
  conn: ConnState | 'none'
  hubLoaded: boolean
  hubFailed: boolean
  localLoaded: boolean
  projects: Record<string, Project>
  projectStatus: Record<string, ProjectRuntimeStatus>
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
  settings: Record<string, unknown>
  picks: Partial<Record<AgentKind, AgentPick>>
  providers: ProviderInfo[]
  harnesses: HarnessInfo[]
  pending: Record<string, { id: number; parts: InputPart[]; queued: boolean; client?: string }[]>
  restore: Record<string, DraftRestore | undefined>
}

const [state, setState] = createStore<State>({
  boot: 'loading',
  conn: 'none',
  hubLoaded: false,
  hubFailed: false,
  localLoaded: false,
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
  settings: {},
  picks: {},
  providers: [],
  harnesses: [],
  pending: {},
  restore: {},
})
export { state }

export const loaded = () => state.hubLoaded || (state.hubFailed && (state.localLoaded || !localConnected()))

export const hubDown = () => state.conn !== 'open' && (state.hubLoaded || state.hubFailed)

export function harnessOf(agent: AgentKind, machine?: string) {
  return pickHarness(agent, state.harnesses, { machine: machine ? state.machines[machine] : undefined })
}

export function threadHarness(thread: string) {
  const t = state.threads[thread]
  return pickHarness(t?.agent ?? 'claude', state.harnesses, {
    session: state.views[thread]?.harness,
    machine: t?.machine ? state.machines[t.machine] : undefined,
  })
}

export function liveStatus(t: Thread): Live {
  const w = state.working[t.id]
  if (t.status !== 'idle' || !w) return t.status
  return w.agents ? 'running' : w.commands ? 'background' : t.status
}

export function backgroundOn(machine: string): boolean {
  return Object.values(state.threads).some((t) => t.machine === machine && !!state.working[t.id])
}

export function waitingSince(t: Thread): number | undefined {
  return state.working[t.id]?.since
}

let conn: Conn | null = null
let hubSnap: SourceSnapshot | null = null
let localSnap: SourceSnapshot | null = null
let localMachineId: string | null = null
let localProjectId: string | null = null
let runnerHubUrl = ''
const [thisComputer, setThisComputer] = createSignal<ComputerLink>({ kind: 'none' })
export { thisComputer }

export function thisComputerName(): string | undefined {
  return localSnap?.machines[0]?.name
}

function updateThisComputer() {
  setThisComputer(computerLink(hubSnap, localSnap, runnerHubUrl, hubOrigin()))
}
const localThreadIds = new Set<string>()
const raw = new Map<string, StoredEvent[]>()
const subscribed = new Set<string>()
const catching = new Map<string, StoredEvent[]>()
const TAIL = 4

function isLocalThread(id: string): boolean {
  if (localThreadIds.has(id)) return true
  const t = state.threads[id]
  return !!(localMachineId && t?.machine === localMachineId)
}

function isLocalProject(id: string): boolean {
  if (localProjectId && id === localProjectId) return true
  const p = state.projects[id]
  return !!(localMachineId && p?.default_machine === localMachineId)
}

function transportFor(c: AppCall) {
  return pickTransport(c, {
    hubConnected: !!conn && state.conn === 'open',
    localConnected: !!desktop() && localConnected(),
    localMachineId,
    localProjectId,
    isLocalThread,
    isLocalProject,
  })
}

export async function github(op: 'github_auth' | 'github_sign_in' | 'github_cancel_sign_in' | 'github_sign_out') {
  setState('github', await call<GithubSignIn>({ op }))
}

export function sendsLocally(thread: string): boolean {
  return transportFor({ op: 'send', thread, input: [], queue: false }) === 'local'
}

function dispatchCall<T = unknown>(c: AppCall): Promise<T> {
  const d = desktop()
  const target = transportFor(c)
  if (target === 'local' && d) {
    return d.local.call<T>(c)
  }
  if (!conn) return Promise.reject(new Error("The hub isn't connected"))
  return conn.call<T>(c)
}

let pendingId = 0

export function addPending(thread: string, parts: InputPart[], queued = false, client?: string) {
  const id = ++pendingId
  setState('pending', thread, (l) => [...(l ?? []), { id, parts, queued, client }])
  return id
}

export function settlePending(thread: string, id: number, queued: boolean) {
  if (queued) dropPending(thread, id)
  else setState('pending', thread, (l) => (l ?? []).map((p) => (p.id === id ? { ...p, queued: false } : p)))
}

export function dropPending(thread: string, id: number) {
  setState('pending', thread, (l) => (l ?? []).filter((p) => p.id !== id))
}

const stoppedAt = new Map<string, number>()
const STOP_RETURNS = 60_000

export function restoreDraft(thread: string, texts: string[], replace = false) {
  const clean = texts.filter((x) => x.trim())
  if (!clean.length) return
  setState('restore', thread, (prev) =>
    replace || !prev ? { texts: clean, replace } : { texts: [...prev.texts, ...clean], replace: prev.replace },
  )
}

export function takeRestored(thread: string): DraftRestore | null {
  const cur = state.restore[thread]
  if (!cur?.texts.length) return null
  setState('restore', thread, undefined)
  return cur
}

export async function stopThread(thread: string) {
  stoppedAt.set(thread, Date.now())
  const r = await call<{ unsent?: Queued[] }>({ op: 'interrupt', thread })
  restoreDraft(
    thread,
    (r?.unsent ?? []).map((q) => textOf(q.input)),
  )
}

const textOf = (parts: InputPart[]) =>
  parts
    .filter((p) => p.type === 'text')
    .map((p) => (p.type === 'text' ? p.text : ''))
    .join('\n')

function returnUnread(thread: string, fresh: StoredEvent[]) {
  const at = stoppedAt.get(thread)
  if (!at) return
  if (Date.now() - at > STOP_RETURNS) {
    stoppedAt.delete(thread)
    return
  }
  const v = state.views[thread]
  if (!v) return
  const texts: string[] = []
  for (const e of fresh) {
    if (e.kind === 'turn_completed') stoppedAt.delete(thread)
    if (e.kind !== 'unread' || e.ts < at) continue
    for (const t of v.turns) {
      if (`${t.id}:input` === e.item) texts.push(textOf(t.input))
      for (const x of t.entries)
        if (x.type === 'item' && x.item.id === e.item && x.item.body.type === 'user_message') texts.push(textOf(x.item.body.content))
    }
  }
  restoreDraft(thread, texts)
}

function addEvents(thread: string, events: StoredEvent[]) {
  const list = raw.get(thread) ?? []
  const last = list.length ? list[list.length - 1].seq : 0
  const fresh = events.filter((e) => e.seq > last)
  if (!fresh.length) return
  const seen = new Set(list.flatMap((e) => (e.kind === 'item_completed' && e.item.type === 'user_message' ? [e.item.id] : [])))
  let arrived = 0
  for (const e of fresh)
    if (e.kind === 'item_completed' && e.item.type === 'user_message' && !seen.has(e.item.id)) {
      seen.add(e.item.id)
      arrived++
    }
  if (arrived && state.pending[thread]?.length)
    setState('pending', thread, (l) => {
      const sending = l.filter((p) => !p.queued)
      const gone = new Set(sending.slice(0, arrived).map((p) => p.id))
      return l.filter((p) => !gone.has(p.id))
    })
  list.push(...fresh)
  raw.set(thread, list)
  if (!state.views[thread]) setState('views', thread, emptyView())
  setState(
    'views',
    thread,
    produce((v) => {
      for (const e of fresh) apply(v, e)
    }),
  )
  returnUnread(thread, fresh)
}

function resetThread(thread: string) {
  raw.set(thread, [])
  setState('views', thread, emptyView())
  setState('earlier', thread, null)
}

function showHistory(thread: string, events: StoredEvent[], from: number | null) {
  raw.set(thread, events)
  const hadTurn = events.some((e) => e.kind === 'turn_started' || (e.kind === 'item_completed' && e.item.type === 'user_message'))
  batch(() => {
    setState('views', thread, reconcile(buildView(events, from !== null), { key: 'id', merge: true }))
    setState('earlier', thread, from)
    setState('loading', thread, false)
    if (hadTurn && state.pending[thread]?.length) setState('pending', thread, (l) => (l ?? []).filter((p) => p.queued))
  })
}

function subscribe(id: string) {
  const had = raw.has(id)
  if (!had) {
    catching.set(id, [])
    setState('loading', id, true)
  }
  void dispatchCall({ op: 'subscribe', thread: id, after_seq: raw.get(id)?.at(-1)?.seq ?? 0, tail: TAIL })
    .then(() => {
      const caught = catching.get(id)
      catching.delete(id)
      if (!caught) return
      if (caught.length)
        addEvents(
          id,
          caught.sort((a, b) => a.seq - b.seq),
        )
      else if (!raw.has(id)) showHistory(id, [], null)
    })
    .catch(() => catching.delete(id))
    .finally(() => setState('loading', id, false))
}

const fetchingDetail = new Map<string, Promise<void>>()

export function loadItemDetail(thread: string, itemId: string, seq: number): Promise<void> {
  const key = `${thread}:${seq}`
  const existing = fetchingDetail.get(key)
  if (existing) return existing
  const p = (async () => {
    const full = await call<StoredEvent>({ op: 'event_detail', thread, seq })
    if (full.kind !== 'item_completed' && full.kind !== 'item_started') return
    const list = raw.get(thread)
    if (list) {
      const idx = list.findIndex((e) => e.seq === seq)
      if (idx >= 0) list[idx] = full
    }
    const { id: _id, parent: _parent, ...rest } = full.item
    const body = rest as ItemBody
    if (state.views[thread])
      setState(
        'views',
        thread,
        produce((v) => {
          patchItemDetail(v, itemId, body)
        }),
      )
  })().finally(() => fetchingDetail.delete(key))
  fetchingDetail.set(key, p)
  return p
}

const fetching = new Map<string, Promise<void>>()

export function loadEarlier(id: string, toSeq?: number): Promise<void> {
  const busy = fetching.get(id)
  if (busy) return toSeq === undefined ? busy : busy.then(() => loadEarlier(id, toSeq))
  const from = state.earlier[id]
  if (from == null) return Promise.resolve()
  const load = (async () => {
    const r = await call<{ events: StoredEvent[]; from_seq: number; earlier: boolean }>({
      op: 'earlier',
      thread: id,
      before_seq: from,
      to_seq: toSeq,
    })
    if (state.earlier[id] !== from) return
    const have = raw.get(id) ?? []
    const seen = new Set(have.map((e) => e.seq))
    const merged = [...r.events.filter((e) => !seen.has(e.seq)), ...have].sort((a, b) => a.seq - b.seq)
    showHistory(id, merged, r.earlier ? r.from_seq : null)
  })().finally(() => fetching.delete(id))
  fetching.set(id, load)
  return load
}

export const loadingEarlier = (id: string) => fetching.get(id)

export function findIn(id: string, query: string) {
  return call<Found>({ op: 'find', thread: id, query })
}

export async function refreshUsage(agent?: AgentKind) {
  const r = await call<AgentUsage | AgentUsage[]>({ op: 'refresh_usage', ...(agent ? { agent } : {}) })
  const list = Array.isArray(r) ? r : r ? [r] : []
  batch(() => {
    for (const u of list) setState('usage', u.agent, u)
  })
  return list
}

export async function updateSettings(patch: Record<string, unknown>) {
  const next = await call<Record<string, unknown>>({ op: 'set_settings', settings: patch })
  if (next && typeof next === 'object') setState('settings', next)
  return next
}

export function rememberPick(agent: AgentKind, settings: AgentSettings) {
  if (state.conn !== 'open' || !Object.keys(settings).length) return
  void call({ op: 'set_pick', agent, settings }).catch(() => {})
}

function setPicks(picks: AgentPick[]) {
  setState('picks', reconcile(Object.fromEntries(picks.map((p) => [p.agent, p]))))
}

const DEVICE_MODE_KEYS: Partial<Record<AgentKind, string>> = {
  claude: 'corra_last_settings',
  antigravity: 'corra_last_settings_antigravity',
}

function adoptDeviceModes() {
  for (const [agent, key] of Object.entries(DEVICE_MODE_KEYS) as [AgentKind, string][]) {
    const saved = localStorage.getItem(key)
    if (saved === null) continue
    let mode: string | undefined
    try {
      mode = (JSON.parse(saved) as AgentSettings | null)?.permission_mode
    } catch {
      mode = undefined
    }
    if (!mode || state.picks[agent]?.permission_mode) {
      localStorage.removeItem(key)
      continue
    }
    void call({ op: 'set_pick', agent, settings: { permission_mode: mode } })
      .then(() => localStorage.removeItem(key))
      .catch(() => {})
  }
}

export async function refreshCatalogState() {
  if (state.conn !== 'open') return
  setState('providers', await call<ProviderInfo[]>({ op: 'list_providers' }).catch(() => state.providers))
}

function putThread(t: Thread) {
  setState('threads', t.id, {
    machine: undefined,
    session_id: undefined,
    pinned_at: undefined,
    settled_at: undefined,
    hidden_at: undefined,
    ...t,
  })
}

function recomputeMerged(source: 'hub' | 'local', extra?: { settings?: Record<string, unknown>; providers?: ProviderInfo[] }) {
  const merged = mergeSources(hubSnap, localSnap)
  localMachineId = merged.localMachineId
  localProjectId = merged.localProjectId
  localThreadIds.clear()
  for (const id of merged.localThreadIds) localThreadIds.add(id)
  batch(() => {
    setState(
      produce((s) => {
        for (const k of Object.keys(s.projects)) delete s.projects[k]
        const keepProjects = new Set(merged.projects.map((p) => p.id))
        for (const k of Object.keys(s.projectStatus)) if (!keepProjects.has(k)) delete s.projectStatus[k]
        for (const k of Object.keys(s.machines)) delete s.machines[k]
        if (extra) {
          for (const k of Object.keys(s.working)) delete s.working[k]
          for (const k of Object.keys(s.sent)) delete s.sent[k]
        }
        const keep = new Set(merged.threads.map((t) => t.id))
        for (const k of Object.keys(s.threads)) if (!keep.has(k)) delete s.threads[k]
        for (const p of merged.projects) s.projects[p.id] = p
        for (const x of merged.machines) s.machines[x.id] = x
        if (extra?.settings && typeof extra.settings === 'object') s.settings = extra.settings
        if (Array.isArray(extra?.providers)) s.providers = extra.providers
        if (source === 'hub') s.hubLoaded = true
        else s.localLoaded = true
      }),
    )
    for (const t of merged.threads) putThread(t)
  })
  updateThisComputer()
}

function upsertInSnap(snap: SourceSnapshot | null, t: Thread): SourceSnapshot | null {
  if (!snap) return snap
  const idx = snap.threads.findIndex((x) => x.id === t.id)
  if (idx >= 0) snap.threads[idx] = t
  else snap.threads.push(t)
  return snap
}

function onMessage(m: HubToApp, source: 'hub' | 'local' = 'hub') {
  switch (m.t) {
    case 'snapshot':
      if (source === 'hub') {
        checkBuild(m.build)
        hubSnap = { projects: [...m.projects], machines: [...m.machines], threads: [...m.threads] }
        recomputeMerged('hub', { settings: m.settings, providers: m.providers })
        setPicks(m.picks)
        adoptDeviceModes()
        if (m.harnesses?.length) setState('harnesses', m.harnesses)
      } else {
        localSnap = { projects: [...m.projects], machines: [...m.machines], threads: [...m.threads] }
        if (typeof m.settings?.local_unsynced_events === 'number') {
          setLocalUnsynced(m.settings.local_unsynced_events)
        }
        runnerHubUrl = typeof m.settings?.local_hub_url === 'string' ? m.settings.local_hub_url : ''
        recomputeMerged('local')
        if (!hubSnap && m.providers.length) setState('providers', m.providers)
        if (!hubSnap && m.harnesses?.length) setState('harnesses', m.harnesses)
        if (state.boot === 'loading' || state.boot === 'unreachable') {
          setState('boot', 'ready')
        }
        for (const t of subscribed) {
          if (isLocalThread(t) && !raw.get(t)?.length) subscribe(t)
        }
      }
      break
    case 'project':
      if (source === 'hub' && hubSnap) {
        hubSnap.projects = [...hubSnap.projects.filter((p) => p.id !== m.project.id), m.project]
      }
      setState('projects', m.project.id, m.project)
      break
    case 'project_removed':
      if (source === 'hub' && hubSnap) {
        hubSnap.projects = hubSnap.projects.filter((p) => p.id !== m.project)
      }
      setState('projects', m.project, undefined!)
      setState('projectStatus', m.project, undefined!)
      break
    case 'project_status':
      setState('projectStatus', m.project, { stage: m.stage, setup: m.setup })
      break
    case 'machine':
      if (source === 'hub' && hubSnap) {
        hubSnap.machines = [...hubSnap.machines.filter((x) => x.id !== m.machine.id), m.machine]
      } else if (source === 'local' && localSnap) {
        localSnap.machines = [m.machine]
      }
      if (source === 'hub' && localMachineId === m.machine.id && localConnected()) {
        setState('machines', m.machine.id, { ...m.machine, status: 'connected' })
      } else {
        setState('machines', m.machine.id, m.machine)
      }
      if (m.machine.id === localMachineId) updateThisComputer()
      break
    case 'thread':
      if (source === 'local') {
        localThreadIds.add(m.thread.id)
        upsertInSnap(localSnap, m.thread)
        const existing = state.threads[m.thread.id]
        const hubProjectForLocal = localMachineId
          ? Object.values(state.projects).find((p) => p.default_machine === localMachineId && p.id !== localProjectId)
          : undefined
        putThread({
          ...m.thread,
          project: existing?.project ?? hubProjectForLocal?.id ?? m.thread.project,
        })
      } else {
        upsertInSnap(hubSnap, m.thread)
        const local = localConnected() ? localSnap?.threads.find((t) => t.id === m.thread.id) : undefined
        putThread(local ? withLocal(m.thread, local) : m.thread)
      }
      break
    case 'thread_removed':
      if (source === 'local') {
        localThreadIds.delete(m.thread)
        if (localSnap) localSnap.threads = localSnap.threads.filter((t) => t.id !== m.thread)
      } else if (hubSnap) {
        hubSnap.threads = hubSnap.threads.filter((t) => t.id !== m.thread)
      }
      setState('threads', m.thread, undefined!)
      break
    case 'reset':
      resetThread(m.thread)
      if (subscribed.has(m.thread)) subscribe(m.thread)
      break
    case 'events':
      if (catching.has(m.thread)) catching.get(m.thread)!.push(...m.events)
      else addEvents(m.thread, m.events)
      break
    case 'window':
      showHistory(m.thread, [...m.events], m.earlier ? m.from_seq : null)
      break
    case 'delta': {
      const d = m.delta
      if (!state.views[d.thread]) setState('views', d.thread, emptyView())
      setState(
        'views',
        d.thread,
        produce((v) => applyDelta(v, d.turn, d.item, d.parent ?? undefined, d.delta)),
      )
      break
    }
    case 'status':
      setState('live', m.thread, m.status as LiveStatus)
      break
    case 'settings':
      if (source === 'hub') setState('settings', m.settings)
      break
    case 'picks':
      if (source === 'hub') setPicks(m.picks)
      break
    case 'usage':
      setState('usage', m.usage.agent, m.usage)
      break
    case 'sent':
      setState('sent', m.thread, m.at)
      break
    case 'working':
      setState('working', m.thread, m.agents || m.commands ? { agents: m.agents, commands: m.commands, since: m.since } : undefined!)
      break
    case 'hub_update':
      setState('hubUpdate', { version: m.version ?? undefined, changes: m.changes ?? undefined })
      break
    case 'github_auth':
      setState('github', m.auth)
      break
    case 'queue':
      setState('queues', m.thread, m.items)
      setState('pending', m.thread, (l) => (l ?? []).filter((p) => !p.queued))
      break
    case 'not_sent': {
      const p = state.pending[m.thread]?.find((x) => x.client === m.client_id)
      if (p) {
        dropPending(m.thread, p.id)
        restoreDraft(m.thread, [textOf(p.parts)])
      }
      break
    }
    case 'notify':
      for (const f of noticeListeners) f(m.notice)
      break
    case 'term_output':
      termListeners.get(m.term)?.data(b64bytes(m.data))
      break
    case 'term_exit':
      termListeners.get(m.term)?.exit()
      break
    case 'reply':
      break
  }
}

const noticeListeners = new Set<(n: unknown) => void>()
export function listenNotices(f: (n: unknown) => void) {
  noticeListeners.add(f)
  return () => noticeListeners.delete(f)
}

type TermListener = { data: (bytes: Uint8Array) => void; exit: () => void }
const termListeners = new Map<string, TermListener>()
export function listenTerm(term: string, l: TermListener) {
  termListeners.set(term, l)
  return () => termListeners.delete(term)
}
export function b64bytes(s: string): Uint8Array {
  const bin = atob(s)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

let connGen = 0
let hubRetryTimer: number | undefined

function startConn(url: () => string, onRefused?: () => void, onSignedOut?: () => void) {
  conn?.close()
  const gen = ++connGen
  conn = new Conn(
    url,
    (m) => onMessage(m, 'hub'),
    () => {
      for (const t of subscribed) {
        if (!isLocalThread(t) || !localConnected()) subscribe(t)
      }
    },
    onRefused,
    (s) => {
      if (gen !== connGen) return
      setState('conn', s)
      if (s === 'closed') setState('hubFailed', true)
    },
    onSignedOut,
  )
  setState('conn', conn.state())
}

const sameOrigin = () => `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}`

function wsOriginFrom(httpOrigin: string): string {
  const u = new URL(httpOrigin)
  return `${u.protocol === 'https:' ? 'wss:' : 'ws:'}//${u.host}`
}

const [bootBeforeSetup, setBootBeforeSetup] = createSignal<State['boot'] | null>(null)

export function enterOfflineMode() {
  clearTimeout(hubRetryTimer)
  setState('hubFailed', true)
  setBootBeforeSetup(null)
  setState('boot', 'ready')
}

export function canLeaveHubSetup() {
  const prev = bootBeforeSetup()
  return prev !== null && prev !== 'loading' && prev !== 'setup'
}

export function openHubSetup() {
  if (state.boot !== 'setup') setBootBeforeSetup(state.boot)
  setState('boot', 'setup')
}

export function closeHubSetup() {
  const prev = bootBeforeSetup()
  setBootBeforeSetup(null)
  if (prev && prev !== 'loading' && prev !== 'setup') setState('boot', prev)
}

async function connectHub(httpOrigin: string, canRunLocalOnly: boolean): Promise<void> {
  clearTimeout(hubRetryTimer)
  let auth: { signed_in: boolean }
  try {
    auth = await authState()
  } catch {
    setState('hubFailed', true)
    if (canRunLocalOnly && localConnected()) {
      setState('boot', 'ready')
      hubRetryTimer = window.setTimeout(() => void connectHub(httpOrigin, true), 5000)
    } else {
      setState('boot', 'unreachable')
      if (canRunLocalOnly) {
        hubRetryTimer = window.setTimeout(() => void connectHub(httpOrigin, true), 5000)
      }
    }
    return
  }
  if (!auth.signed_in) {
    clearDeviceToken()
    setState('boot', 'signin')
    return
  }
  const signedOut = () => {
    clearDeviceToken()
    setState('boot', 'signin')
  }
  const wsBase = wsOriginFrom(httpOrigin)
  startConn(
    () => {
      const token = deviceToken()
      const query = deviceQuery(!!desktop(), navigator)
      return `${wsBase}/app?${query}${token ? `&token=${encodeURIComponent(token)}` : ''}`
    },
    () => {
      void authState()
        .then((a) => {
          if (a.signed_in) return
          conn?.close()
          signedOut()
        })
        .catch(() => {})
    },
    signedOut,
  )
  setState('boot', 'ready')
}

export async function boot() {
  const d = desktop()
  if (d) {
    d.local.onMessage((m) => onMessage(m, 'local'))
    d.local.onConnected((up) => {
      setLocalConnected(up)
      if (up) {
        if (state.boot === 'loading' || state.boot === 'unreachable') setState('boot', 'ready')
        for (const t of subscribed) {
          if (isLocalThread(t)) subscribe(t)
        }
      }
    })
    const up = await d.local.connected().catch(() => false)
    setLocalConnected(up)
    if (up) {
      setState('boot', 'ready')
    }
    const activeHub = await d.hubs.active().catch(() => null)
    const fallbackHttp = location.protocol === 'http:' || location.protocol === 'https:' ? location.origin : null
    const hubOrigin = activeHub?.url ?? fallbackHttp
    if (!hubOrigin) {
      setHubOrigin('')
      setHubConfigured(false)
      setState('hubFailed', true)
      if (!up) setState('boot', 'setup')
      return
    }
    setHubOrigin(hubOrigin)
    setHubConfigured(true)
    await connectHub(hubOrigin, true)
    return
  }
  setHubOrigin('')
  setHubConfigured(true)
  await connectHub(sameOrigin().replace(/^ws/, 'http'), false)
}

export function call<T = unknown>(c: AppCall): Promise<T> {
  return dispatchCall<T>(c)
}

export function openThread(id: string) {
  if (subscribed.has(id)) return
  subscribed.add(id)
  subscribe(id)
}

export function closeThread(id: string) {
  if (!subscribed.delete(id)) return
  void dispatchCall({ op: 'unsubscribe', thread: id }).catch(() => {})
}

export const eventsOf = (id: string) => raw.get(id) ?? []
