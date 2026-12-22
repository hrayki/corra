import type { Thread } from '../proto/Thread'

const lastSentAt = (t: Thread, sent: Record<string, number>) => sent[t.id] ?? t.created_at

export function lastSentBy(threads: Thread[], sent: Record<string, number>, groupOf: (t: Thread) => string) {
  const out = new Map<string, number>()
  for (const t of threads) {
    if (t.hidden_at) continue
    const at = lastSentAt(t, sent)
    const g = groupOf(t)
    if (at > (out.get(g) ?? -Infinity)) out.set(g, at)
  }
  return out
}

export const newestSentFirst = (sent: Record<string, number>) => (a: Thread, b: Thread) =>
  lastSentAt(b, sent) - lastSentAt(a, sent) || a.id.localeCompare(b.id)

export function byProject(open: Thread[], all: Thread[], sent: Record<string, number>, nameOf: (t: Thread) => string) {
  const last = lastSentBy(all, sent, nameOf)
  const lists = new Map<string, Thread[]>()
  for (const t of open) {
    const list = lists.get(nameOf(t))
    if (list) list.push(t)
    else lists.set(nameOf(t), [t])
  }
  return [...lists]
    .map(([name, list]) => ({ name, open: list.sort(newestSentFirst(sent)) }))
    .sort((a, b) => (last.get(b.name) ?? 0) - (last.get(a.name) ?? 0) || a.name.localeCompare(b.name))
}
