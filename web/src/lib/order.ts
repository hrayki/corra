import type { Thread } from '../proto/Thread'

export function lastSentBy(threads: Thread[], sent: Record<string, number>, groupOf: (t: Thread) => string) {
  const out = new Map<string, number>()
  for (const t of threads) {
    if (t.hidden_at) continue
    const at = sent[t.id] ?? t.created_at
    const g = groupOf(t)
    if (at > (out.get(g) ?? -Infinity)) out.set(g, at)
  }
  return out
}
