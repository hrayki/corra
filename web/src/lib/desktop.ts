import { createEffect, createSignal } from 'solid-js'
import { go, route } from './nav'
import { parse } from './route'
import { desktop, type UpdateState } from './bridge'
import { initAutoPair } from './pair'
import { liveStatus, hubConnected, localConnected, state } from './state'
import { working } from './status'
import { call } from './transport'
import { appSwapped } from './version'

const [desktopUpdate, setDesktopUpdate] = createSignal<UpdateState | null>(null)

export { desktopUpdate }

export const followsHub = (u: UpdateState | null) => !!u?.appOnly && hubConnected()

const READY = new Set<UpdateState['status']>(['available', 'failed', 'downloading', 'verifying', 'restarting'])

export function desktopUpdateReady(u: UpdateState | null): boolean {
  if (followsHub(u)) return false
  return !!u && READY.has(u.status)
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
  d.updates.onSwapped(appSwapped)
  createEffect(() => {
    if (!hubConnected()) return
    void call({ op: 'hub_version', check: false })
      .then((hub) => d.updates.follow(hub.version))
      .catch((e) => console.warn("couldn't follow the hub's version", e))
  })

  initAutoPair(d)

  d.onNavigate((hash) => {
    if (hash) go(parse(hash))
  })

  createEffect(() => {
    const r = route()
    void d.windows.setActiveThread(r.kind === 'thread' ? r.id : null).catch(() => undefined)
  })

  createEffect(() => {
    const all = Object.values(state.threads).filter((t) => !t.hidden_at && !t.settled_at)
    const busy = all.filter((t) => working(t.status)).length
    const waitingList = all
      .filter((t) => t.status === 'waiting' || liveStatus(t) === 'asks')
      .sort((a, b) => b.updated_at - a.updated_at)
      .map((t) => ({ id: t.id, title: t.title }))
    void d.windows
      .setTrayStats({
        hubConnected: hubConnected(),
        localConnected: localConnected(),
        working: busy,
        waiting: waitingList.length,
        waitingThreads: waitingList,
      })
      .catch(() => undefined)
  })
}
