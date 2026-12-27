import { createEffect } from 'solid-js'
import { createStore } from 'solid-js/store'
import type { Thread } from '../proto/Thread'
import { state } from './state'
import { call } from './transport'

const [replies, setReplies] = createStore<Record<string, { seq: number; text: string }>>({})
const asking = new Map<string, number>()

export const replyOf = (t: Thread) => (t.last_reply_seq ? replies[t.id] : { seq: 0, text: '' })

const isDue = (t: Thread) => t.last_reply_seq > Math.max(replies[t.id]?.seq ?? 0, asking.get(t.id) ?? 0)

let wanted = new Map<string, number>()

async function fetchReplies() {
  const due = wanted
  wanted = new Map()
  try {
    const found = await call({ op: 'last_replies', threads: [...due.keys()] })
    for (const [id, seq] of due) {
      const reply = found.find((r) => r.thread === id)
      setReplies(id, { seq: Math.max(seq, reply?.seq ?? 0), text: reply?.text ?? '' })
    }
  } finally {
    for (const id of due.keys()) asking.delete(id)
  }
}

export function learnReplies(threads: () => Thread[]) {
  createEffect(() => {
    if (state.conn !== 'open') return
    for (const t of threads()) {
      if (!isDue(t)) continue
      asking.set(t.id, t.last_reply_seq)
      if (!wanted.size) queueMicrotask(() => void fetchReplies().catch((e) => console.warn("couldn't read the threads' answers", e)))
      wanted.set(t.id, t.last_reply_seq)
    }
  })
}
