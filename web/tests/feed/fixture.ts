import { cacheScope, clearCache, loadCachedThread, pruneCachedThreads, saveCachedThread } from '../../src/lib/cache'
import {
  addPending,
  closeThread,
  dropPending,
  eventsOf,
  loadFold,
  openThread,
  receiveFeed,
  resubscribe,
  settlePending,
  stopThread,
  takeRestored,
} from '../../src/lib/feed'
import { setState, state } from '../../src/lib/state'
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
      eventsOf: typeof eventsOf
      loadFold: typeof loadFold
      entriesOf: (id: string) => Array<[string, number | string]>
      hasView: (id: string) => boolean
      receiveFeed: typeof receiveFeed
      stopThread: typeof stopThread
      takeRestored: typeof takeRestored
      addPending: typeof addPending
      dropPending: typeof dropPending
      settlePending: typeof settlePending
      pendingOf: (id: string) => string[]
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
  eventsOf,
  loadFold,
  entriesOf: (id: string) =>
    (state.views[id]?.turns[0]?.entries ?? []).map<[string, number | string]>((e) =>
      e.type === 'fold' ? ['fold', e.fold.steps] : e.type === 'item' ? ['item', e.item.id] : [e.type, ''],
    ),
  hasView: (id: string) => typeof state.views[id] !== 'undefined',
  receiveFeed,
  stopThread,
  takeRestored,
  addPending,
  dropPending,
  settlePending,
  pendingOf: (id: string) => (state.pending[id] ?? []).map((p) => p.client),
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
          resubscribe(() => true)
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
