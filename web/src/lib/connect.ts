import { produce } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import type { LocalState } from '../proto/LocalState'
import { authState, clearDeviceToken, deviceToken, hubOrigin, setHubOrigin, syncDeviceToken } from './auth'
import { desktop } from './bridge'
import { cacheScope, clearCache, loadCachedSnapshot, pruneCachedThreads, saveCachedSnapshot, type SnapshotMessage } from './cache'
import { Conn, deviceQuery, type ConnSocket } from './conn'
import { receiveDictated } from './dictating'
import { receiveEnv } from './envs'
import { dropThreadCache, receiveFeed, resubscribe } from './feed'
import { hydrateSnapshot, reduce, type HubPhase, type StateMessage } from './model'
import { noteChatgptPush, refreshCatalogState } from './hub'
import { chooseConnection, RunnerPipeSocket } from './runner'
import { prefs } from './prefs'
import { localActive, setState, state } from './state'
import { useConn } from './transport'
import { checkBuild } from './version'

const NOTICE_GRACE_MS = 1_500
const SNAPSHOT_SAVE_MS = 300
const SNAPSHOT_INITIAL_SAVE_MS = 80
const SW_REGISTER_MS = 500
const FLUSH_WITHIN_MS = 100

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

export type PhoneMsg = Extract<HubToApp, { t: 'phone_video' | 'phone_frame' }>
const phoneListeners = new Set<(m: PhoneMsg) => void>()
export function listenPhone(f: (m: PhoneMsg) => void) {
  phoneListeners.add(f)
  return () => phoneListeners.delete(f)
}

export function b64bytes(s: string): Uint8Array {
  const bin = atob(s)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

type QueuedMsg = { m: StateMessage }
let queuedMsgs: QueuedMsg[] = []
let flushTimer: ReturnType<typeof setTimeout> | undefined
let flushFrame = 0
let snapSaveTimer: ReturnType<typeof setTimeout> | undefined
let activeScope = ''
let swRegistered = false

function plain<T>(v: T): T {
  return JSON.parse(JSON.stringify(v))
}

function isCacheable(m: StateMessage): boolean {
  switch (m.t) {
    case 'snapshot':
    case 'project':
    case 'project_removed':
    case 'project_status':
    case 'machine':
    case 'thread':
    case 'thread_removed':
    case 'settings':
    case 'picks':
    case 'accounts':
    case 'servers':
    case 'logins':
    case 'choices':
    case 'usage':
    case 'sent':
      return true
    case 'delta':
    case 'status':
    case 'working':
    case 'doing':
    case 'asks_access':
    case 'hub_update':
    case 'github_auth':
    case 'chatgpt_auth':
    case 'queue':
    case 'not_sent':
    case 'taken_back':
    case 'phone_status':
    case 'speech':
      return false
  }
}

function scheduleSnapshotSave(immediate = false) {
  const scope = activeScope
  if (!scope) return
  clearTimeout(snapSaveTimer)
  snapSaveTimer = setTimeout(
    () => {
      const snapshot: SnapshotMessage = plain({
        t: 'snapshot',
        projects: Object.values(state.projects),
        deleted_projects: Object.values(state.deletedProjects),
        machines: Object.values(state.machines),
        threads: Object.values(state.threads),
        settings: state.settings ?? undefined,
        providers: state.providers,
        picks: Object.values(state.picks).filter((p): p is NonNullable<typeof p> => !!p),
        harnesses: state.harnesses,
        logins: state.logins,
        accounts: state.accounts,
        servers: state.servers,
        choices: state.choices,
        speech: state.speech ? { ...state.speech, getting: undefined, error: undefined } : undefined,
      })
      void saveCachedSnapshot(scope, {
        snapshot,
        sent: plain(state.sent),
        usage: plain(state.usage),
        projectStatus: plain(state.projectStatus),
      })
    },
    immediate ? SNAPSHOT_INITIAL_SAVE_MS : SNAPSHOT_SAVE_MS,
  )
}

function registerAssetSw() {
  if (swRegistered || desktop() || typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return
  if (location.protocol !== 'https:' && location.protocol !== 'http:') return
  swRegistered = true
  setTimeout(() => {
    void navigator.serviceWorker.register('/sw.js').catch((e) => console.warn("couldn't register the service worker", e))
  }, SW_REGISTER_MS)
}

const serverPlaces = () => JSON.stringify(state.servers.filter((s) => s.joined).map((s) => [s.id, s.name]))

function flushSoon() {
  if (flushTimer !== undefined) return
  flushTimer = setTimeout(flushQueued, FLUSH_WITHIN_MS)
  if (typeof requestAnimationFrame === 'function') flushFrame = requestAnimationFrame(flushQueued)
}

function flushQueued() {
  clearTimeout(flushTimer)
  flushTimer = undefined
  if (flushFrame) cancelAnimationFrame(flushFrame)
  flushFrame = 0
  if (!queuedMsgs.length) return
  const batch = queuedMsgs
  queuedMsgs = []
  let hubSnap = false
  let hubChanged = false
  const online = state.local.hubConnected
  const removed: string[] = []
  const places = serverPlaces()
  setState(
    produce((s) => {
      for (const { m } of batch) {
        reduce(s, m)
        if (m.t === 'snapshot') hubSnap = true
        if (isCacheable(m)) hubChanged = true
        if (m.t === 'thread_removed') removed.push(m.thread)
      }
    }),
  )
  if (!hubSnap && serverPlaces() !== places) void refreshCatalogState()
  for (const id of removed) dropThreadCache(id)
  if (hubSnap && state.connection === 'runner-linked' && state.local.hubConnected !== online) resubscribe(() => true)
  if (hubSnap && activeScope) {
    const keep = new Set(Object.keys(state.threads))
    void pruneCachedThreads(activeScope, keep)
  }
  if (hubChanged) scheduleSnapshotSave(hubSnap)
}

function receive(m: HubToApp) {
  switch (m.t) {
    case 'events':
    case 'window':
    case 'reset':
      flushQueued()
      return receiveFeed(m)
    case 'env_vars':
      return receiveEnv(m.env)
    case 'dictated':
      return receiveDictated(m)
    case 'notify':
      for (const f of noticeListeners) f(m.notice)
      return
    case 'term_output':
      termListeners.get(m.term)?.data(b64bytes(m.data))
      return
    case 'term_exit':
      termListeners.get(m.term)?.exit()
      return
    case 'phone_video':
    case 'phone_frame':
      for (const f of phoneListeners) f(m)
      return
    case 'reply':
      return flushQueued()
    case 'signed_out':
      return
  }
  if (m.t === 'snapshot') {
    checkBuild(m.build)
    registerAssetSw()
  }
  if (m.t === 'chatgpt_auth') noteChatgptPush()
  queuedMsgs.push({ m })
  flushSoon()
}

let connGen = 0
let downTimer: ReturnType<typeof setTimeout> | undefined
let offlineListening = false

const setHub = (phase: HubPhase) => setState('hub', phase)

function clearDownNotice() {
  clearTimeout(downTimer)
  downTimer = undefined
  setState('connDown', false)
}

function armDownNotice(gen: number) {
  if (gen !== connGen) return
  if (typeof navigator !== 'undefined' && navigator.onLine === false) {
    clearTimeout(downTimer)
    downTimer = undefined
    setState('connDown', true)
    return
  }
  if (downTimer !== undefined || state.connDown) return
  downTimer = setTimeout(() => {
    downTimer = undefined
    if (gen === connGen && state.conn !== 'open' && (state.hubLoaded || state.hubFailed)) {
      setState('connDown', true)
    }
  }, NOTICE_GRACE_MS)
}

function listenOffline() {
  if (offlineListening || typeof window === 'undefined') return
  offlineListening = true
  window.addEventListener('offline', () => {
    if (state.conn !== 'open' && (state.hubLoaded || state.hubFailed)) setState('connDown', true)
  })
}

function wsOriginFrom(httpOrigin: string): string {
  const u = new URL(httpOrigin)
  return `${u.protocol === 'https:' ? 'wss:' : 'ws:'}//${u.host}`
}

type Via = 'hub' | 'runner-linked' | 'runner-local'

type StartConn = {
  url: () => string
  socket?: () => ConnSocket
  via: Via
  scope: string
}

function startConn(opts: StartConn): number {
  const { via, scope } = opts
  const gen = ++connGen
  activeScope = scope
  listenOffline()
  clearDownNotice()
  setState('conn', 'connecting')
  let checkingAuth = false
  const signedOut = () => {
    clearTimeout(snapSaveTimer)
    clearDownNotice()
    void clearDeviceToken()
    void clearCache(scope)
    setState('hubLoaded', false)
    setHub('signin')
  }
  const onRefused =
    via === 'hub'
      ? () => {
          if (gen !== connGen || checkingAuth) return
          checkingAuth = true
          void authState()
            .then((a) => {
              if (gen !== connGen) return
              if (a.signed_in) return
              useConn(null)
              signedOut()
            })
            .catch((e) => {
              if (gen !== connGen) return
              console.warn("couldn't check the sign-in after the hub refused the connection", e)
              setState('hubFailed', true)
              if (!state.hubLoaded) {
                setHub('unreachable')
              } else {
                setState('connDown', true)
              }
            })
            .finally(() => {
              checkingAuth = false
            })
        }
      : undefined
  const conn = new Conn(
    opts.url,
    (m) => receive(m),
    () => {
      if (gen !== connGen) return
      clearDownNotice()
      setState('hubFailed', false)
      if (via !== 'runner-local') setHub('open')
      resubscribe(() => true)
    },
    onRefused,
    (s) => {
      if (gen !== connGen) return
      setState('conn', s)
      if (s === 'open') {
        clearDownNotice()
        setState('hubFailed', false)
      } else if (s === 'closed') {
        setState('hubFailed', true)
        armDownNotice(gen)
      } else if (state.hubLoaded || state.hubFailed) {
        armDownNotice(gen)
      }
    },
    signedOut,
    opts.socket,
  )
  useConn(conn)
  return gen
}

function loadCached(scope: string, gen: number) {
  void loadCachedSnapshot(scope).then((cached) => {
    if (!cached || gen !== connGen || state.hubLoaded) return
    if (state.hub === 'signin') return
    setState(
      produce((s) =>
        hydrateSnapshot(s, cached.snapshot, {
          sent: cached.sent,
          usage: cached.usage,
          projectStatus: cached.projectStatus,
        }),
      ),
    )
    if (state.hub === 'checking' || state.hub === 'unreachable') setHub('open')
    if (state.conn !== 'open') armDownNotice(gen)
  })
}

function connectHub(httpOrigin: string) {
  const scope = cacheScope(httpOrigin)
  const wsBase = wsOriginFrom(httpOrigin)
  const gen = startConn({
    url: () => {
      const token = deviceToken()
      const query = deviceQuery(!!desktop(), navigator)
      return `${wsBase}/app?${query}${token ? `&token=${encodeURIComponent(token)}` : ''}`
    },
    via: 'hub',
    scope,
  })
  loadCached(scope, gen)
}

function connectRunner(linked: boolean) {
  const d = desktop()
  if (!d) return
  const scope = cacheScope(hubOrigin())
  const gen = startConn({
    url: () => '',
    socket: () => new RunnerPipeSocket(d.local, linked),
    via: linked ? 'runner-linked' : 'runner-local',
    scope,
  })
  if (linked) loadCached(scope, gen)
}

function applyLocal(local: LocalState) {
  setState('local', {
    connected: true,
    unsynced: local.unsynced_events,
    hubUrl: local.hub_url,
    machine: local.machine_id ?? null,
    project: local.project_id ?? null,
    recentFolders: local.recent_folders,
  })
  if (state.connection !== 'runner-linked') setState('local', 'hubConnected', local.hub_connected)
}

let pushedRunner: LocalState | null | undefined

function followRunner(local: LocalState | null) {
  pushedRunner = local
  if (local) applyLocal(local)
  else setState('local', 'connected', false)
  if (state.connection === null) {
    if (local && prefs.withoutHub.get() && !hubOrigin() && !state.hubLoaded) useLocalOnly()
    return
  }
  if (state.connection !== 'hub' && state.connection !== 'runner-linked') return
  if (state.hub === 'signin' || state.offline) return
  const active = hubOrigin()
  if (!active) return
  const choice = chooseConnection(active, local)
  if (choice.kind === 'runner' && choice.linked && state.connection === 'hub') {
    setState('connection', 'runner-linked')
    connectRunner(true)
  } else if (choice.kind === 'hub' && state.connection === 'runner-linked') {
    setState('connection', 'hub')
    connectHub(active)
  }
}

export async function connectLocalRunner(): Promise<void> {
  const d = desktop()
  if (!d) return
  const local = await d.local.state().catch((e) => {
    console.warn("couldn't read the runner state", e)
    return null
  })
  if (!local) throw new Error("The local runner isn't answering yet.")
  applyLocal(local)
  useLocalOnly()
}

function useLocalOnly() {
  setState('connection', 'runner-local')
  setHubOrigin('')
  setState('hubFailed', true)
  setHub('unset')
  connectRunner(false)
}

export function enterOfflineMode() {
  clearDownNotice()
  setState({ hubFailed: true, offline: true, setupOpen: false })
  if (desktop() && !localActive()) {
    void connectLocalRunner().catch((e) => console.warn("couldn't use the local runner offline", e))
  }
}

export function openHubSetup() {
  setState('setupOpen', true)
}

export function closeHubSetup() {
  setState('setupOpen', false)
}

export async function boot() {
  const d = desktop()
  if (!d) {
    setHubOrigin('')
    connectHub(location.origin)
    return
  }
  d.local.onChanged(followRunner)
  const [active, fetched] = await Promise.all([
    d.hubs.active().catch((e) => {
      console.warn("couldn't read the active hub", e)
      return null
    }),
    d.local.state().catch((e) => {
      console.warn("couldn't read the runner state", e)
      return null
    }),
  ])
  const local = pushedRunner === undefined ? fetched : pushedRunner
  if (local) applyLocal(local)
  const choice = active || prefs.withoutHub.get() ? chooseConnection(active?.url ?? null, local) : ({ kind: 'none' } as const)
  switch (choice.kind) {
    case 'runner':
      if (!choice.linked) {
        useLocalOnly()
        return
      }
      setState('connection', 'runner-linked')
      setHubOrigin(choice.hubUrl)
      await syncDeviceToken()
      connectRunner(true)
      return
    case 'hub':
      setState('connection', 'hub')
      setHubOrigin(choice.hubUrl)
      await syncDeviceToken()
      connectHub(choice.hubUrl)
      return
    case 'none':
      setState('connection', null)
      setHubOrigin('')
      setState('hubFailed', true)
      setHub('unset')
      return
  }
}
