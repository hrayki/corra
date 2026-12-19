import { cacheScope, clearCache, loadCachedThread, pruneCachedThreads, saveCachedThread } from '../../src/lib/cache'
import { addPending, closeThread, dropPending, eventsOf, loadTurnDetail, openThread, receiveFeed, turnIncomplete } from '../../src/lib/feed'
import { setState } from '../../src/lib/state'
import { call, useConn } from '../../src/lib/transport'
import { Conn } from '../../src/lib/conn'
import { prefs } from '../../src/lib/prefs'
import { canReloadForUpdate, checkBuild } from '../../src/lib/version'
import type { HubToApp } from '../../src/proto/HubToApp'

declare global {
  interface Window {
    feedApi: {
      cacheScope: typeof cacheScope
      clearCache: typeof clearCache
      loadCachedThread: typeof loadCachedThread
      pruneCachedThreads: typeof pruneCachedThreads
      saveCachedThread: typeof saveCachedThread
      openThread: typeof openThread
      closeThread: typeof closeThread
      loadTurnDetail: typeof loadTurnDetail
      turnIncomplete: typeof turnIncomplete
      eventsOf: typeof eventsOf
      receiveFeed: typeof receiveFeed
      addPending: typeof addPending
      dropPending: typeof dropPending
      call: typeof call
      checkBuild: typeof checkBuild
      canReloadForUpdate: typeof canReloadForUpdate
      reloadedAt: () => number
      clearReloadedAt: () => void
      connect: (wsUrl: string) => Promise<void>
      disconnect: () => void
    }
  }
}

window.feedApi = {
  cacheScope,
  clearCache,
  loadCachedThread,
  pruneCachedThreads,
  saveCachedThread,
  openThread,
  closeThread,
  loadTurnDetail,
  turnIncomplete,
  eventsOf,
  receiveFeed,
  addPending,
  dropPending,
  call,
  checkBuild,
  canReloadForUpdate,
  reloadedAt: () => prefs.reloadedAt.get(),
  clearReloadedAt: () => prefs.reloadedAt.set(0),
  connect(wsUrl: string) {
    return new Promise<void>((resolve) => {
      const c = new Conn(
        () => wsUrl,
        (m: HubToApp) => {
          if (m.t === 'events' || m.t === 'window' || m.t === 'reset') receiveFeed(m)
        },
        () => {
          setState('conn', 'open')
          resolve()
        },
      )
      useConn(c)
    })
  },
  disconnect() {
    useConn(null)
    setState('conn', 'closed')
  },
}
