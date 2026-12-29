import { createEffect, createRoot, createSignal } from 'solid-js'
import { createStore } from 'solid-js/store'
import type { AgentKind } from '../proto/AgentKind'
import type { Thread } from '../proto/Thread'
import { hubOrigin } from './auth'
import { blankHarness, pickHarness, withSession } from './harness'
import { computerLink, initialState, type State } from './model'
import { canLeaveSetup, screenOf, type ScreenInputs } from './screen'
import { statusWord, type Live, type Shown, type WordContext } from './status'
import type { AgentUsage } from '../proto/AgentUsage'
import { MAIN } from './accounts'
import { limitedNow } from './usage'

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

export const onceBack = (does: 'send' | 'start') =>
  localActive() ? `${does === 'send' ? 'Sends' : 'Starts'} when the hub is back` : `Keep Corra open to ${does} it`

const AWAY_FOR_GOOD_MS = 5 * 60_000
const [hubAround, setHubAround] = createSignal(false)
createRoot(() => {
  let gone: ReturnType<typeof setTimeout> | undefined
  createEffect(() => {
    clearTimeout(gone)
    if (hubConnected()) setHubAround(true)
    else gone = setTimeout(() => setHubAround(false), AWAY_FOR_GOOD_MS)
  })
})
export { hubAround }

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

export const turnsDone = (thread: string) => state.views[thread]?.turns.filter((t) => t.outcome).length ?? 0

export function threadUsage(t: Thread): AgentUsage | undefined {
  const other = t.settings.account && t.settings.account !== MAIN ? t.settings.account : undefined
  return other ? state.accounts.find((a) => a.id === other)?.usage : state.usage[t.agent]
}

export function threadWord(t: Thread, shown: Shown, c: WordContext = {}): string {
  return statusWord(shown, { limited: shown === 'error' && limitedNow(threadUsage(t)), ...c })
}

export const ranByThisAgent = (thread: string, seq: number | undefined) => seq === undefined || seq > (state.live[thread]?.agent_since ?? 0)

export function backgroundOn(machine: string): boolean {
  return Object.values(state.threads).some((t) => t.machine === machine && !!state.working[t.id])
}

export function waitingSince(t: Thread): number | undefined {
  return state.working[t.id]?.since
}
