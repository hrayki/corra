import { createEffect, createRoot, createSignal } from 'solid-js'
import { boot } from '../../src/lib/connect'
import { state } from '../../src/lib/state'
import { call } from '../../src/lib/transport'

declare global {
  interface Window {
    connection: {
      titles: () => string[]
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

window.connection = {
  titles,
  redraws,
  sent: (thread) => state.sent[thread],
  titleOnceAnswered: (thread) => call({ op: 'mark_unread', thread }).then(() => state.threads[thread]?.title),
}

void boot()
