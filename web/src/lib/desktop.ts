import { createEffect, createSignal } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import type { HubToApp } from '../proto/HubToApp'
import { route } from './route'
import { state } from './store'

export type DesktopUpdateState = {
  status: 'idle' | 'checking' | 'available' | 'downloading' | 'verifying' | 'restarting' | 'up_to_date' | 'error'
  currentVersion: string
  availableVersion?: string
  changesUrl?: string
  progressPct?: number
  error?: string
}

export type HubProfile = {
  id: string
  name: string
  url: string
  machineId?: string
  localSocket?: string
  runnerTokenFile?: string
}

export type CorraDesktopApi = {
  info(): Promise<{ version: string; platform: string; keyringAvailable: boolean }>
  hubs: {
    list(): Promise<HubProfile[]>
    active(): Promise<HubProfile | null>
    add(input: { name: string; url: string }): Promise<HubProfile>
    switch(id: string): Promise<HubProfile>
    remove(id: string): Promise<boolean>
  }
  local: {
    connected(): Promise<boolean>
    call<T = unknown>(body: AppCall): Promise<T>
    onMessage(cb: (msg: HubToApp) => void): () => void
    onConnected(cb: (up: boolean) => void): () => void
  }
  runner: {
    status(): Promise<{ installed: boolean; running: boolean; socketReachable: boolean; detail?: string }>
    pair(req: { hubUrl: string; code?: string; sessionToken?: string; name?: string }): Promise<unknown>
    start(): Promise<void>
    startLocal(): Promise<void>
    stop(): Promise<void>
    restart(): Promise<void>
    logs(lines?: number): Promise<string>
  }
  updates: {
    state(): Promise<DesktopUpdateState>
    check(): Promise<DesktopUpdateState>
    install(): Promise<DesktopUpdateState>
    onState(cb: (state: DesktopUpdateState) => void): () => void
  }
  windows: {
    popOutThread(threadId: string): Promise<boolean>
    setActiveThread(threadId: string | null): Promise<boolean>
    notify(payload: { threadId: string; title: string; body: string; kind: 'waiting' | 'done' | 'error' }): Promise<boolean>
    setTrayStats(stats: {
      hubConnected: boolean
      localConnected: boolean
      working: number
      waiting: number
      waitingThreads: { id: string; title: string }[]
    }): Promise<boolean>
  }
  onNavigate(cb: (hash: string) => void): () => void
}

declare global {
  interface Window {
    corraDesktop?: CorraDesktopApi
  }
}

export function desktop(): CorraDesktopApi | null {
  return typeof window !== 'undefined' && window.corraDesktop ? window.corraDesktop : null
}

const [desktopUpdate, setDesktopUpdate] = createSignal<DesktopUpdateState | null>(null)
const [localConnected, setLocalConnected] = createSignal(false)
const [localUnsynced, setLocalUnsynced] = createSignal(0)
const [hubConfigured, setHubConfigured] = createSignal(true)

export { desktopUpdate, localConnected, setLocalConnected, localUnsynced, setLocalUnsynced, hubConfigured, setHubConfigured }

export function desktopUpdateReady(u: DesktopUpdateState | null): boolean {
  return !!u && (u.status === 'available' || u.status === 'downloading' || u.status === 'verifying' || u.status === 'restarting')
}

let initialized = false

export function initDesktopBridge(): void {
  if (initialized) return
  const d = desktop()
  if (!d) return
  initialized = true

  void d.updates
    .state()
    .then(setDesktopUpdate)
    .catch(() => undefined)
  d.updates.onState(setDesktopUpdate)

  d.onNavigate((hash) => {
    if (hash) location.hash = hash
  })

  createEffect(() => {
    const r = route()
    void d.windows.setActiveThread(r.kind === 'thread' ? r.id : null).catch(() => undefined)
  })

  createEffect(() => {
    const all = Object.values(state.threads).filter((t) => !t.hidden_at && !t.settled_at)
    const working = all.filter((t) => t.status === 'running' || t.status === 'starting').length
    const waitingList = all
      .filter((t) => t.status === 'waiting')
      .sort((a, b) => b.updated_at - a.updated_at)
      .map((t) => ({ id: t.id, title: t.title }))
    void d.windows
      .setTrayStats({
        hubConnected: state.conn === 'open',
        localConnected: localConnected(),
        working,
        waiting: waitingList.length,
        waitingThreads: waitingList,
      })
      .catch(() => undefined)
  })
}
