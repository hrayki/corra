import type { Thread } from '../proto/Thread.ts'
import { mostUrgent, working, type Shown } from './status.ts'

const newestFirst = (a: Thread, b: Thread) =>
  Number(!!a.settled_at) - Number(!!b.settled_at) ||
  (a.settled_at ? b.updated_at - a.updated_at : 0) ||
  b.created_at - a.created_at ||
  b.id.localeCompare(a.id)

export function nestUnder(list: Thread[]) {
  const byId = new Map(list.map((t) => [t.id, t]))
  const children = new Map<string, Thread[]>()
  const nested = new Set<string>()
  for (const t of list) {
    const parent = t.nested ? t.started_by : undefined
    if (!parent || parent === t.id) continue
    const p = byId.get(parent)
    if (!p) continue
    const kids = children.get(parent)
    if (kids) kids.push(t)
    else children.set(parent, [t])
    nested.add(t.id)
  }
  for (const kids of children.values()) kids.sort(newestFirst)
  return { children, nested }
}

export const familySettled = (t: Thread, kids: Thread[]) => !!t.settled_at && kids.every((k) => k.settled_at)

export function families(list: Thread[]) {
  const { children, nested } = nestUnder(list)
  const top = list.filter((t) => !nested.has(t.id))
  const done = (t: Thread) => familySettled(t, children.get(t.id) ?? [])
  return { open: top.filter((t) => !done(t)), settled: top.filter(done) }
}

export function startedBy(threads: Thread[], parent: string) {
  return threads.filter((t) => t.started_by === parent && t.id !== parent && !t.hidden_at).sort(newestFirst)
}

export function nestedMark(shown: Shown[]): Shown {
  return mostUrgent(shown) ?? (shown.some(working) ? 'running' : 'idle')
}

export function nestedTally(shown: Shown[]) {
  const count = (f: (s: Shown) => boolean) => shown.filter(f).length
  return [
    [count(working), 'working'],
    [count((s) => s === 'waiting' || s === 'asks'), 'waiting for you'],
    [count((s) => s === 'error'), 'failed'],
    [count((s) => s === 'idle' || s === 'done'), 'finished'],
  ]
    .filter(([n]) => n)
    .map(([n, word]) => `${n} ${word}`)
}
