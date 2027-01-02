import type { Machine } from '../proto/Machine'
import { paired } from './catalog'
import { isAwake } from './machines'
import { toastHere } from './toast'
import { errorText } from './action'
import { call } from './transport'
import { state } from './state'

const pick = (n: number, one: string, many: string) => (n === 1 ? one : many)

export const threadCount = (n: number) => `${n.toLocaleString('en-US')} ${pick(n, 'thread', 'threads')}`

export const bringWords = (n: number) => pick(n, 'Bring it in', 'Bring them in')

export const areNotIn = (n: number) => pick(n, "isn't in Corra yet", "aren't in Corra yet")

export const computers = () =>
  Object.values(state.machines)
    .filter((m) => paired(m.provider) && m.status !== 'destroyed' && m.status !== 'destroying')
    .sort((a, b) => a.name.localeCompare(b.name))

export const progress = (m: Machine) => {
  const b = m.outside?.bringing
  return b && `${Math.min(b.done + 1, b.total).toLocaleString('en-US')} of ${b.total.toLocaleString('en-US')}`
}

export const needsBringing = (m: Machine) =>
  !!m.outside && (!!m.outside.bringing || !!m.outside.failed || !!m.outside.count || !!m.outside.missed?.length)

export const toOffer = () => computers().find((m) => m.outside?.bringing || (m.outside?.asks && isAwake(m)))

const failed =
  (tell = toastHere()) =>
  (e: unknown) =>
    tell(errorText(e))

export const bringThreads = (m: Machine) => call({ op: 'bring_threads', machine: m.id }).catch(failed())

export const leaveThreads = (m: Machine) => {
  const n = m.outside?.count ?? 0
  const tell = toastHere()
  return call({ op: 'leave_threads', machine: m.id })
    .then(() => tell(`${pick(n, 'It stays', 'They stay')} on ${m.name}. ${bringWords(n)} any time from Settings › Threads.`, 'info'))
    .catch(failed(tell))
}

export const lookForThreads = (m: Machine) => void call({ op: 'look_for_threads', machine: m.id }).catch(failed())
