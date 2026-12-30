import { produce } from 'solid-js/store'
import { reduce, type StateMessage } from '../src/lib/model'
import { setState } from '../src/lib/state'

export type Call = { op: string; [field: string]: unknown }

declare global {
  interface Window {
    heard: Call[]
    refused: Record<string, string>
    replies: Record<string, unknown>
    hubSays: (m: StateMessage) => void
  }
}

window.heard = []
window.refused = {}
window.replies = {}
window.hubSays = (m) => setState(produce((s) => reduce(s, m)))

export async function hear(c: Call, usual: (c: Call) => unknown = () => null): Promise<unknown> {
  window.heard.push(JSON.parse(JSON.stringify(c)) as Call)
  if (c.op in window.refused) throw new Error(window.refused[c.op])
  const reply = window.replies[c.op]
  if (typeof reply === 'function') return (reply as () => unknown)()
  return c.op in window.replies ? reply : usual(c)
}
