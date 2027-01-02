import { createEffect, createRoot, createSignal } from 'solid-js'
import { cacheScope, loadCachedSnapshot } from '../../src/lib/cache'
import { boot } from '../../src/lib/connect'
import { state } from '../../src/lib/state'
import * as managers from '../../src/lib/managers'
import { call } from '../../src/lib/transport'
import type { Thread } from '../../src/proto/Thread'

declare global {
  interface Window {
    managers: typeof managers
    threadNamed: (id: string) => Thread | undefined
    connection: {
      titles: () => string[]
      cachedTitles: () => Promise<string[]>
      redraws: () => number
      sent: (thread: string) => number | undefined
      titleOnceAnswered: (thread: string) => Promise<string | undefined>
    }
  }
}

const [redraws, setRedraws] = createSignal(0)
const titles = () => Object.values(state.threads).map((t) => t.title)

createRoot(() =>
  createEffect(() => {
    titles()
    setRedraws((n) => n + 1)
  }),
)

window.managers = managers
window.threadNamed = (id) => state.threads[id]
window.connection = {
  titles,
  cachedTitles: async () => (await loadCachedSnapshot(cacheScope(location.origin)))?.snapshot.threads.map((t) => t.title) ?? [],
  redraws,
  sent: (thread) => state.sent[thread],
  titleOnceAnswered: (thread) => call({ op: 'mark_unread', thread }).then(() => state.threads[thread]?.title),
}

void boot()
