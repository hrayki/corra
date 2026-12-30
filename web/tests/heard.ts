import { produce } from 'solid-js/store'
import { reduce, type StateMessage } from '../src/lib/model'
import { setState, state } from '../src/lib/state'
import type { Machine } from '../src/proto/Machine'
import type { Project } from '../src/proto/Project'
import type { Thread } from '../src/proto/Thread'

export type Call = { op: string; action?: { do?: string; text?: string }; [field: string]: unknown }

export type Known = { machine: Machine; project: Project; thread: Thread }

declare global {
  interface Window {
    heard: Call[]
    refused: Record<string, string>
    replies: Record<string, unknown>
    hubSays: (m: StateMessage) => void
    known: (what: string, id: string) => unknown
  }
}

window.heard = []
window.refused = {}
window.replies = {}
window.known = (what, id) => state[`${what as keyof Known}s`][id]
window.hubSays = (m) => setState(produce((s) => reduce(s, m)))

export async function hear(c: Call, usual: (c: Call) => unknown = () => null): Promise<unknown> {
  window.heard.push(JSON.parse(JSON.stringify(c)) as Call)
  if (c.op in window.refused) throw new Error(window.refused[c.op])
  const reply = window.replies[c.op]
  if (typeof reply === 'function') return (reply as () => unknown)()
  return c.op in window.replies ? reply : usual(c)
}
