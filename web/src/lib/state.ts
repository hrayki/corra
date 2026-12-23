import { createStore } from 'solid-js/store'
import type { AgentKind } from '../proto/AgentKind'
import type { Thread } from '../proto/Thread'
import { hubOrigin } from './auth'
import { blankHarness, pickHarness, withSession } from './harness'
import { computerLink, initialState, type State } from './model'
import { canLeaveSetup, screenOf, type ScreenInputs } from './screen'
import type { Live } from './status'

const [state, setState] = createStore<State>(initialState())
export { state, setState }

const screenInputs = (): ScreenInputs => ({
  hub: state.hub,
  local: (state.connection === 'runner-linked' || state.connection === 'runner-local') && state.local.connected,
  offline: state.offline,
  setupOpen: state.setupOpen,
})

export const screen = () => screenOf(screenInputs())
export const canLeaveHubSetup = () => canLeaveSetup(screenInputs())

export const localConnected = () => state.local.connected
export const localUnsynced = () => state.local.unsynced
export const hubConfigured = () => state.hub !== 'unset'

export const localActive = () => (state.connection === 'runner-linked' || state.connection === 'runner-local') && state.conn === 'open'

export const hubConnected = () => {
  if (state.conn !== 'open' || state.connection === 'runner-local') return false
  return state.connection === 'runner-linked' ? state.local.hubConnected : true
}

export const loaded = () => state.hubLoaded

export const synced = () => state.hubSynced

export const hubDown = () => {
  if (state.connection === 'runner-linked') return state.conn !== 'open' || state.connDown || !state.local.hubConnected
  if (state.connection === 'runner-local') return state.conn !== 'open' || state.connDown
  return state.connDown || (state.conn !== 'open' && state.hubFailed && !state.hubLoaded)
}

export const thisComputer = () =>
  computerLink(
    state.connection === 'runner-local' || !state.hubLoaded ? null : { machines: Object.values(state.machines) },
    { machine: state.local.machine, hubUrl: state.local.hubUrl },
    hubOrigin(),
  )

export const thisComputerName = (): string | undefined => (state.local.machine ? state.machines[state.local.machine]?.name : undefined)

export function harnessOf(agent: AgentKind, machine?: string) {
  return pickHarness(agent, state.harnesses, { machine: machine ? state.machines[machine] : undefined })
}

export function threadCaps(thread: string) {
  const t = state.threads[thread]
  const kind = t?.agent ?? state.harnesses[0]?.kind ?? 'claude'
  return withSession(state.harnesses.find((h) => h.kind === kind) ?? blankHarness(kind), state.views[thread]?.harness)
}

export function threadHarness(thread: string) {
  const t = state.threads[thread]
  return pickHarness(t?.agent ?? state.harnesses[0]?.kind ?? 'claude', state.harnesses, {
    session: state.views[thread]?.harness,
    machine: t?.machine ? state.machines[t.machine] : undefined,
  })
}

export function liveStatus(t: Thread): Live {
  const w = state.working[t.id]
  if (t.status !== 'idle') return t.status
  if (w?.agents) return 'running'
  if (state.asks[t.id]) return 'asks'
  return w?.commands ? 'background' : 'idle'
}

export function backgroundOn(machine: string): boolean {
  return Object.values(state.threads).some((t) => t.machine === machine && !!state.working[t.id])
}

export function waitingSince(t: Thread): number | undefined {
  return state.working[t.id]?.since
}
