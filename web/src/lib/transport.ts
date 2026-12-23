import { createSignal } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import type { Conn } from './conn'
import type { Reply } from './reply'
import { hubDown, state } from './state'

let conn: Conn | null = null
const [activeConn, setActiveConn] = createSignal<Conn | null>(null)

export function useConn(next: Conn | null) {
  const unanswered = conn?.close() ?? []
  conn = next
  setActiveConn(next)
  if (next) next.takeOver(unanswered)
  else for (const u of unanswered) u.reject(new Error('Lost the connection'))
}

export function hasUnsentCalls(): boolean {
  return !!activeConn()?.hasUnsent() || Object.values(state.pending).some((l) => l.length > 0)
}

export const waitsForHub = (message: string) => hubDown() && !!activeConn()?.waiting().includes(message)

export const withdraw = (message: string, edit: boolean) => !!conn?.withdraw(message, edit)

export function call<C extends AppCall>(c: C): Promise<Reply<C>> {
  if (!conn) return Promise.reject(new Error("The hub isn't connected"))
  return conn.call(c)
}
