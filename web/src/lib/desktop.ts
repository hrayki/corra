import { createEffect, createSignal } from 'solid-js'
import { route } from './route'
import { desktop, type DesktopUpdateState } from './bridge'
import { localConnected, state } from './store'
import { working } from './status'

const [desktopUpdate, setDesktopUpdate] = createSignal<DesktopUpdateState | null>(null)

export { desktopUpdate }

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
    const busy = all.filter((t) => working(t.status)).length
    const waitingList = all
      .filter((t) => t.status === 'waiting')
      .sort((a, b) => b.updated_at - a.updated_at)
      .map((t) => ({ id: t.id, title: t.title }))
    void d.windows
      .setTrayStats({
        hubConnected: state.conn === 'open',
        localConnected: localConnected(),
        working: busy,
        waiting: waitingList.length,
        waitingThreads: waitingList,
      })
      .catch(() => undefined)
  })
}
