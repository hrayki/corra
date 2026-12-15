import { cacheScope, clearCache, loadCachedThread, pruneCachedThreads, saveCachedThread } from '../../src/lib/cache'
import { closeThread, eventTag, eventsOf, openThread, receiveFeed } from '../../src/lib/feed'
import { setState } from '../../src/lib/state'
import { useConn } from '../../src/lib/transport'
import { Conn } from '../../src/lib/conn'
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
      eventTag: typeof eventTag
      eventsOf: typeof eventsOf
      receiveFeed: typeof receiveFeed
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
  eventTag,
  eventsOf,
  receiveFeed,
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
