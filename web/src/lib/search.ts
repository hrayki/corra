import { batch, createSignal, onCleanup } from 'solid-js'
import { errorText } from './action'
import { call } from './transport'
import type { ContextPart } from '../proto/ContextPart'
import type { SearchedThread } from '../proto/SearchedThread'

export type Messages =
  | { state: 'off' }
  | { state: 'waiting' }
  | { state: 'found'; threads: SearchedThread[]; indexed?: number }
  | { state: 'failed'; why: string }

export type Passage = { thread: string; seq: number; words: string[] }

export const [passage, setPassage] = createSignal<Passage | null>(null)

export const markedWords = (context: ContextPart[]) => context.filter((p) => p.marked).map((p) => p.text)

const UNSPACED = /[\u0e00-\u0eff\u1000-\u109f\u1780-\u17ff\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

const enough = (query: string) => query.length > 1 || UNSPACED.test(query)

export function createMessageSearch() {
  const [messages, setMessages] = createSignal<Messages>({ state: 'off' })
  const [answered, setAnswered] = createSignal(true)
  let wanted = ''
  let busy = false
  let gone = false

  const drain = async () => {
    busy = true
    for (let asking = ''; wanted && wanted !== asking && !gone;) {
      asking = wanted
      const answer = await call({ op: 'search', query: asking }).then(
        (r): Messages => ({ state: 'found', threads: r.threads, indexed: r.indexed }),
        (e): Messages => ({ state: 'failed', why: errorText(e) }),
      )
      if (wanted === asking && !gone)
        batch(() => {
          setMessages(answer)
          setAnswered(true)
        })
    }
    busy = false
  }

  const search = (text: string) => {
    const query = text.trim().replace(/\s+/g, ' ')
    if (query === wanted) return
    wanted = enough(query) ? query : ''
    if (!wanted)
      return batch(() => {
        setMessages({ state: 'off' })
        setAnswered(true)
      })
    setAnswered(false)
    if (messages().state !== 'found') setMessages({ state: 'waiting' })
    if (!busy) void drain()
  }

  onCleanup(() => (gone = true))
  return { messages, answered, search }
}
