import type { AgentAccount } from '../proto/AgentAccount'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentSettings } from '../proto/AgentSettings'
import type { HarnessInfo } from '../proto/HarnessInfo'

export const MAIN = 'main'

export type Seat = { agent: AgentKind; account: string; name: string; label: string; ready: boolean }

export function seatsOf(harnesses: HarnessInfo[], accounts: AgentAccount[]): Seat[] {
  return harnesses.flatMap((h) => [
    { agent: h.kind, account: MAIN, name: '', label: h.name, ready: true },
    ...accounts
      .filter((a) => a.agent === h.kind)
      .map((a) => ({ agent: h.kind, account: a.id, name: a.name, label: `${h.name} · ${a.name}`, ready: a.ready })),
  ])
}

export function seatIn(seats: Seat[], agent: AgentKind, settings: AgentSettings): Seat {
  const account = settings.account ?? MAIN
  return (
    seats.find((s) => s.agent === agent && s.account === account) ?? {
      agent,
      account,
      name: 'Removed account',
      label: 'Removed account',
      ready: false,
    }
  )
}
