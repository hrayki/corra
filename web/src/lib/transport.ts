import { createSignal } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import type { Conn } from './conn'
import type { Reply } from './reply'
import { state } from './state'

let conn: Conn | null = null
const [activeConn, setActiveConn] = createSignal<Conn | null>(null)

export function useConn(next: Conn | null) {
  conn?.close()
  conn = next
  setActiveConn(next)
}

export function hasUnsentCalls(): boolean {
  return !!activeConn()?.hasUnsent() || Object.values(state.pending).some((l) => l.length > 0)
}

export function call<C extends AppCall>(c: C): Promise<Reply<C>> {
  if (!conn) return Promise.reject(new Error("The hub isn't connected"))
  return conn.call(c)
}
