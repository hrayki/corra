import type { AccessAsk } from '../proto/AccessAsk'
import type { AccessCard } from '../proto/AccessCard'
import type { AccessEnd } from '../proto/AccessEnd'
import type { AccessThing } from '../proto/AccessThing'
import { ACCESS, type RequestView, type ThreadView } from './timeline.ts'

const HOUR_MS = 3_600_000

export type AccessState =
  | { is: 'waiting' }
  | { is: 'allowed'; until: number }
  | { is: 'always' }
  | { is: 'refused' }
  | { is: 'cancelled'; why?: AccessEnd }
  | { is: 'ended'; at: number; why: AccessEnd }

export function accessState(r: RequestView, ask: AccessAsk): AccessState {
  if (!r.response) return { is: 'waiting' }
  if (r.response.type === 'deny') return { is: 'refused' }
  if (r.response.type !== 'allow') return { is: 'cancelled', why: r.ended?.why }
  if (r.response.always) return { is: 'always' }
  if (r.ended) return { is: 'ended', at: r.ended.at, why: r.ended.why }
  return { is: 'allowed', until: (r.answered ?? 0) + ask.hours * HOUR_MS }
}

export function allowedNow(cards: AccessCard[] = []) {
  return cards.flatMap((c) => (c.until === undefined ? [] : [{ ...c, until: c.until }]))
}

export const nameOf = (t: AccessThing) => (t.kind === 'env' ? t.label : t.kind === 'repo' ? t.repo : t.name)

export const holdsFile = (ask: AccessAsk) => ask.things.some((t) => t.kind === 'env')

export const hoursText = (n: number) => `${n} ${n === 1 ? 'hour' : 'hours'}`

function shows(v: ThreadView, id: string) {
  return v.turns.some((t) => [...t.entries, ...t.after].some((e) => e.type === 'request' && e.request.id === id))
}

export function cardsOutOfView(v: ThreadView | undefined, cards: AccessCard[] = []): RequestView[] {
  if (!v) return []
  return cards
    .filter((c) => !shows(v, c.request))
    .map((c) => ({
      id: c.request,
      request: { type: 'hub_action', action: ACCESS, input: c.ask },
      ...(c.until === undefined ? {} : { response: { type: 'allow', always: false }, answered: c.until - c.ask.hours * HOUR_MS }),
    }))
}
