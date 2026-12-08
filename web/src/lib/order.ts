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
