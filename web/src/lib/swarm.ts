import type { Thread } from '../proto/Thread.ts'
import { mostUrgent, type Shown } from './status.ts'

const byAge = (a: Thread, b: Thread) => a.created_at - b.created_at || a.id.localeCompare(b.id)

export function nestWorkers(list: Thread[]) {
  const ids = new Set(list.map((t) => t.id))
  const workers = new Map<string, Thread[]>()
  const nested = new Set<string>()
  for (const t of list) {
    const lead = t.worker ? t.started_by : undefined
    if (!lead || !ids.has(lead) || lead === t.id) continue
    const kids = workers.get(lead)
    if (kids) kids.push(t)
    else workers.set(lead, [t])
    nested.add(t.id)
  }
  for (const kids of workers.values()) kids.sort(byAge)
  return { workers, nested }
}

export function workersOf(threads: Thread[], coordinator: string) {
  return threads.filter((t) => t.worker && t.started_by === coordinator && !t.hidden_at).sort(byAge)
}

export function swarms(workers: Thread[]) {
  const by = new Map<string, Thread[]>()
  for (const w of workers) {
    const id = w.worker!.swarm
    const list = by.get(id)
    if (list) list.push(w)
    else by.set(id, [w])
  }
  return [...by.entries()]
    .map(([id, list]) => ({ id, workers: list, finished: list.every((w) => w.worker!.finished) }))
    .sort((a, b) => Number(a.finished) - Number(b.finished) || b.workers[0].created_at - a.workers[0].created_at)
}

const working = (s: Shown) => s === 'running' || s === 'starting' || s === 'background'

export function swarmMark(shown: Shown[]): Shown {
  return mostUrgent(shown) ?? (shown.some(working) ? 'running' : 'idle')
}

export function swarmTally(shown: Shown[]) {
  const count = (f: (s: Shown) => boolean) => shown.filter(f).length
  return [
    [count(working), 'working'],
    [count((s) => s === 'waiting'), 'waiting for you'],
    [count((s) => s === 'error'), 'failed'],
    [count((s) => s === 'idle' || s === 'done'), 'finished'],
  ]
    .filter(([n]) => n)
    .map(([n, word]) => `${n} ${word}`)
    .join(' · ')
}
