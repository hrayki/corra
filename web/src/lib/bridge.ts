import type { AppCall } from '../proto/AppCall'
import type { HubToApp } from '../proto/HubToApp'
import type { Reply } from './reply'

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
    call<C extends AppCall>(body: C): Promise<Reply<C>>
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
