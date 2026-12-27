import { createMemo, createRoot } from 'solid-js'
import type { Thread } from '../proto/Thread'
import { familySettled, groupLine, groupsWith, nestUnder, standing, type Ask } from './nested'
import { unread } from './seen'
import { liveStatus, state, threadWord } from './state'
import { shownStatus, working, type Live, type Shown, type WordContext } from './status'

export const liveOf = (t: Thread): Live => standing(t, liveStatus(t))

export const ask = (open?: string): Ask => ({ live: liveOf, unread, mine: (t) => state.sent[t.id] !== undefined, open })

export const { kin, atWorkUnder } = createRoot(() => {
  const kin = createMemo(() => nestUnder(Object.values(state.threads).filter((t) => !t.hidden_at)))
  const groups = createMemo(() => {
    const out = new Map<string, Thread[]>()
    for (const [parent, kids] of kin().children) {
      const group = groupsWith(working, kids, liveOf)
      if (group.length) out.set(parent, group)
    }
    return out
  })
  return { kin, atWorkUnder: (parent: string) => groups().get(parent) ?? [] }
})

export function families() {
  const { children, nested } = kin()
  const top = Object.values(state.threads).filter((t) => !t.hidden_at && !nested.has(t.id))
  const done = (t: Thread) => familySettled(t, children.get(t.id) ?? [], ask())
  return { open: top.filter((t) => !done(t)), settled: top.filter(done) }
}

export const starterOf = (t: Thread): Thread | undefined => (kin().nested.has(t.id) ? state.threads[t.started_by ?? ''] : undefined)

export function listedStatus(t: Thread, open?: string): Shown {
  const own = shownStatus(liveStatus(t), unread(t), t.id === open, !!t.settled_at)
  if (kin().nested.has(t.id)) return own === 'done' && !ask().mine(t) ? 'idle' : own
  const resting = own === 'idle' || own === 'done' || own === 'background'
  return resting && atWorkUnder(t.id).length ? 'running' : own
}

export function listedWord(t: Thread, shown: Shown, c?: WordContext) {
  const group = shown === 'running' ? atWorkUnder(t.id) : []
  return group.length ? groupLine(group, liveOf) : threadWord(t, shown, c)
}
