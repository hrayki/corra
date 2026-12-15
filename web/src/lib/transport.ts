import { createSignal } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import { desktop } from './bridge'
import type { Conn } from './conn'
import { pickTransport } from './dual'
import { isLocalProject, isLocalThread } from './model'
import type { Reply } from './reply'
import { state } from './state'

let conn: Conn | null = null
const [activeConn, setActiveConn] = createSignal<Conn | null>(null)

export function useConn(next: Conn | null) {
  conn?.close()
  conn = next
  setActiveConn(next)
}

function target(c: AppCall) {
  return pickTransport(c, {
    hubConnected: !!conn && state.conn === 'open',
    localConnected: !!desktop() && state.local.connected,
    localMachineId: state.local.machine,
    localProjectId: state.local.project,
    isLocalThread: (id) => isLocalThread(state, id),
    isLocalProject: (id) => isLocalProject(state, id),
  })
}

export function hasUnsentCalls(): boolean {
  return !!activeConn()?.hasUnsent() || Object.values(state.pending).some((l) => l.length > 0)
}

export function sendsLocally(thread: string): boolean {
  return target({ op: 'send', thread, input: [], queue: false }) === 'local'
}

export function call<C extends AppCall>(c: C): Promise<Reply<C>> {
  const d = desktop()
  if (target(c) === 'local' && d) return d.local.call(c)
  if (!conn) return Promise.reject(new Error("The hub isn't connected"))
  return conn.call(c)
}
