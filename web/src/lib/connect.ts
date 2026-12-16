import { produce } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import { authState, clearDeviceToken, deviceToken, setHubOrigin } from './auth'
import { desktop } from './bridge'
import { cacheScope, clearCache, loadCachedSnapshot, pruneCachedThreads, saveCachedSnapshot, type SnapshotMessage } from './cache'
import { Conn, deviceQuery } from './conn'
import { dropThreadCache, receiveFeed, resubscribe } from './feed'
import { hydrateSnapshot, isLocalThread, reduce, type HubPhase, type Source, type StateMessage } from './model'
import { setState, state } from './state'
import { useConn } from './transport'
import { checkBuild } from './version'

const NOTICE_GRACE_MS = 1_500
const SNAPSHOT_SAVE_MS = 300
const SNAPSHOT_INITIAL_SAVE_MS = 80
const SW_REGISTER_MS = 500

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

type QueuedMsg = { m: StateMessage; source: Source }
let queuedMsgs: QueuedMsg[] = []
let flushScheduled = false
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
    case 'usage':
    case 'sent':
      return true
    case 'delta':
    case 'status':
    case 'working':
    case 'hub_update':
    case 'github_auth':
    case 'chatgpt_auth':
    case 'claude_auth':
    case 'queue':
    case 'not_sent':
      return false
  }
}

function scheduleSnapshotSave(immediate = false) {
  const scope = activeScope
  if (!scope) return
  clearTimeout(snapSaveTimer)
  snapSaveTimer = setTimeout(
    () => {
      const hub = state.sources.hub
      if (!hub) return
      const snapshot: SnapshotMessage = plain({
        t: 'snapshot',
        projects: hub.projects,
        machines: hub.machines,
        threads: hub.threads,
        settings: state.settings ?? undefined,
        providers: state.providers,
        picks: Object.values(state.picks).filter((p): p is NonNullable<typeof p> => !!p),
        harnesses: state.harnesses,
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

function flushQueued() {
  flushScheduled = false
  if (!queuedMsgs.length) return
  const batch = queuedMsgs
  queuedMsgs = []
  let localSnap = false
  let hubSnap = false
  let hubChanged = false
  const removed: string[] = []
  setState(
    produce((s) => {
      for (const { m, source } of batch) {
        reduce(s, m, source)
        if (m.t === 'snapshot' && source === 'local') localSnap = true
        if (m.t === 'snapshot' && source === 'hub') hubSnap = true
        if (source === 'hub' && isCacheable(m)) hubChanged = true
        if (source === 'hub' && m.t === 'thread_removed') removed.push(m.thread)
      }
    }),
  )
  for (const id of removed) dropThreadCache(id)
  if (hubSnap && activeScope) {
    const keep = new Set(state.sources.hub?.threads.map((t) => t.id) ?? [])
    void pruneCachedThreads(activeScope, keep)
  }
  if (hubChanged) scheduleSnapshotSave(hubSnap)
  if (localSnap) resubscribe((t, loaded) => isLocalThread(state, t) && !loaded)
}

function receive(m: HubToApp, source: Source) {
  switch (m.t) {
    case 'events':
    case 'window':
    case 'reset':
      flushQueued()
      return receiveFeed(m)
    case 'notify':
      for (const f of noticeListeners) f(m.notice)
      return
    case 'term_output':
      termListeners.get(m.term)?.data(b64bytes(m.data))
      return
    case 'term_exit':
      termListeners.get(m.term)?.exit()
      return
    case 'reply':
      return
  }
  if (m.t === 'snapshot' && source === 'hub') {
    checkBuild(m.build)
    registerAssetSw()
  }
  queuedMsgs.push({ m, source })
  if (!flushScheduled) {
    flushScheduled = true
    queueMicrotask(flushQueued)
  }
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

function startConn(wsBase: string, scope: string, retry: boolean) {
  const gen = ++connGen
  activeScope = scope
  listenOffline()
  clearDownNotice()
  setState('conn', 'connecting')
  let checkingAuth = false
  const signedOut = () => {
    clearTimeout(snapSaveTimer)
    clearDownNotice()
    clearDeviceToken()
    void clearCache(scope)
    setHub('signin')
  }
  const conn = new Conn(
    () => {
      const token = deviceToken()
      const query = deviceQuery(!!desktop(), navigator)
      return `${wsBase}/app?${query}${token ? `&token=${encodeURIComponent(token)}` : ''}`
    },
    (m) => receive(m, 'hub'),
    () => {
      if (gen !== connGen) return
      clearDownNotice()
      setState('hubFailed', false)
      resubscribe((t) => !isLocalThread(state, t) || !state.local.connected)
      setHub('open')
    },
    () => {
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
            if (!retry) useConn(null)
          } else {
            setState('connDown', true)
          }
        })
        .finally(() => {
          checkingAuth = false
        })
    },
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
  )
  useConn(conn)
  return gen
}

function connectHub(httpOrigin: string, retry: boolean) {
  const scope = cacheScope(httpOrigin)
  const gen = startConn(wsOriginFrom(httpOrigin), scope, retry)
  void loadCachedSnapshot(scope).then((cached) => {
    if (!cached || gen !== connGen || state.hubLoaded) return
    if (state.hub === 'signin' || state.hub === 'unreachable') return
    setState(
      produce((s) =>
        hydrateSnapshot(s, cached.snapshot, {
          sent: cached.sent,
          usage: cached.usage,
          projectStatus: cached.projectStatus,
        }),
      ),
    )
    if (state.hub === 'checking') setHub('open')
    if (state.conn !== 'open') armDownNotice(gen)
  })
}

export function enterOfflineMode() {
  clearDownNotice()
  setState({ hubFailed: true, offline: true, setupOpen: false })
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
    connectHub(location.origin, false)
    return
  }
  d.local.onMessage((m) => receive(m, 'local'))
  d.local.onConnected((up) => {
    setState('local', 'connected', up)
    if (up) resubscribe((t) => isLocalThread(state, t))
  })
  if (await d.local.connected().catch(() => false)) setState('local', 'connected', true)
  const active = await d.hubs.active().catch(() => null)
  const origin = active?.url ?? (location.protocol === 'http:' || location.protocol === 'https:' ? location.origin : null)
  if (!origin) {
    setHubOrigin('')
    setState('hubFailed', true)
    setHub('unset')
    return
  }
  setHubOrigin(origin)
  connectHub(origin, true)
}
