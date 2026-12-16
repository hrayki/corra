import { createStore } from 'solid-js/store'
import type { AgentKind } from '../proto/AgentKind'
import type { Thread } from '../proto/Thread'
import { hubOrigin } from './auth'
import { computerLink } from './dual'
import { pickHarness } from './harness'
import { initialState, type State } from './model'
import { canLeaveSetup, screenOf, type ScreenInputs } from './screen'
import type { Live } from './status'

const [state, setState] = createStore<State>(initialState())
export { state, setState }

const screenInputs = (): ScreenInputs => ({
  hub: state.hub,
  local: state.local.connected,
  offline: state.offline,
  setupOpen: state.setupOpen,
})

export const screen = () => screenOf(screenInputs())
export const canLeaveHubSetup = () => canLeaveSetup(screenInputs())

export const localConnected = () => state.local.connected
export const localUnsynced = () => state.local.unsynced
export const hubConfigured = () => state.hub !== 'unset'

export const loaded = () => state.hubLoaded || (state.hubFailed && state.localLoaded)

export const synced = () => state.hubSynced || (state.hubFailed && state.localLoaded)

export const hubDown = () => state.connDown || (state.conn !== 'open' && state.hubFailed && !state.hubLoaded)

export const thisComputer = () => computerLink(state.sources.hub, state.sources.local, state.local.hubUrl, hubOrigin())

export const thisComputerName = (): string | undefined => state.sources.local?.machines[0]?.name

export function harnessOf(agent: AgentKind, machine?: string) {
  return pickHarness(agent, state.harnesses, { machine: machine ? state.machines[machine] : undefined })
}

export function threadHarness(thread: string) {
  const t = state.threads[thread]
  return pickHarness(t?.agent ?? 'claude', state.harnesses, {
    session: state.views[thread]?.harness,
    machine: t?.machine ? state.machines[t.machine] : undefined,
  })
}

export function liveStatus(t: Thread): Live {
  const w = state.working[t.id]
  if (t.status !== 'idle' || !w) return t.status
  return w.agents ? 'running' : w.commands ? 'background' : t.status
}

export function backgroundOn(machine: string): boolean {
  return Object.values(state.threads).some((t) => t.machine === machine && !!state.working[t.id])
}

export function waitingSince(t: Thread): number | undefined {
  return state.working[t.id]?.since
}
