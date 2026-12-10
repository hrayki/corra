import { produce } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import { authState, clearDeviceToken, deviceToken, setHubOrigin } from './auth'
import { desktop } from './bridge'
import { Conn, deviceQuery } from './conn'
import { receiveFeed, resubscribe } from './feed'
import { isLocalThread, reduce, type HubPhase, type Source } from './model'
import { setState, state } from './state'
import { useConn } from './transport'
import { checkBuild } from './version'

const RETRY_MS = 5000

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

function receive(m: HubToApp, source: Source) {
  switch (m.t) {
    case 'events':
    case 'window':
    case 'reset':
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
  if (m.t === 'snapshot' && source === 'hub') checkBuild(m.build)
  setState(produce((s) => reduce(s, m, source)))
  if (m.t === 'snapshot' && source === 'local') resubscribe((t, loaded) => isLocalThread(state, t) && !loaded)
}

let connGen = 0
let retryTimer: number | undefined

const setHub = (phase: HubPhase) => setState('hub', phase)

function wsOriginFrom(httpOrigin: string): string {
  const u = new URL(httpOrigin)
  return `${u.protocol === 'https:' ? 'wss:' : 'ws:'}//${u.host}`
}

function startConn(wsBase: string) {
  const gen = ++connGen
  setState('conn', 'connecting')
  const signedOut = () => {
    clearDeviceToken()
    setHub('signin')
  }
  const conn = new Conn(
    () => {
      const token = deviceToken()
      const query = deviceQuery(!!desktop(), navigator)
      return `${wsBase}/app?${query}${token ? `&token=${encodeURIComponent(token)}` : ''}`
    },
    (m) => receive(m, 'hub'),
    () => resubscribe((t) => !isLocalThread(state, t) || !state.local.connected),
    () => {
      void authState()
        .then((a) => {
          if (a.signed_in) return
          useConn(null)
          signedOut()
        })
        .catch((e) => console.warn("couldn't check the sign-in after the hub refused the connection", e))
    },
    (s) => {
      if (gen !== connGen) return
      setState('conn', s)
      if (s === 'closed') setState('hubFailed', true)
    },
    signedOut,
  )
  useConn(conn)
}

async function connectHub(httpOrigin: string, retry: boolean): Promise<void> {
  clearTimeout(retryTimer)
  let signedIn: boolean
  try {
    signedIn = (await authState()).signed_in
  } catch {
    setState('hubFailed', true)
    setHub('unreachable')
    if (retry) retryTimer = window.setTimeout(() => void connectHub(httpOrigin, true), RETRY_MS)
    return
  }
  if (!signedIn) {
    clearDeviceToken()
    setHub('signin')
    return
  }
  startConn(wsOriginFrom(httpOrigin))
  setHub('open')
}

export function enterOfflineMode() {
  clearTimeout(retryTimer)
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
    await connectHub(location.origin, false)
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
  await connectHub(origin, true)
}
