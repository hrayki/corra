import type { Thread } from '../proto/Thread.ts'
import { mostUrgent, working, type Shown } from './status.ts'

const byAge = (a: Thread, b: Thread) => a.created_at - b.created_at || a.id.localeCompare(b.id)

export function nestUnder(list: Thread[]) {
  const byId = new Map(list.map((t) => [t.id, t]))
  const children = new Map<string, Thread[]>()
  const nested = new Set<string>()
  for (const t of list) {
    const parent = t.nested ? t.started_by : undefined
    if (!parent || parent === t.id) continue
    const p = byId.get(parent)
    if (!p || !!p.settled_at !== !!t.settled_at) continue
    const kids = children.get(parent)
    if (kids) kids.push(t)
    else children.set(parent, [t])
    nested.add(t.id)
  }
  for (const kids of children.values()) kids.sort(byAge)
  return { children, nested }
}

export function startedBy(threads: Thread[], parent: string) {
  return threads.filter((t) => t.started_by === parent && t.id !== parent && !t.hidden_at).sort(byAge)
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
