import type { Thread } from '../proto/Thread'
import { needsYou, working, type Live } from './status.ts'

export type LiveOf = (t: Thread) => Live

const startOrder = (a: Thread, b: Thread) => a.created_at - b.created_at || a.id.localeCompare(b.id)

export function nestUnder(list: Thread[]) {
  const byId = new Map(list.map((t) => [t.id, t]))
  const above = (t: Thread) => (t.nested && t.started_by !== t.id ? byId.get(t.started_by ?? '') : undefined)
  const children = new Map<string, Thread[]>()
  const nested = new Set<string>()
  for (const t of list) {
    let top = above(t)
    const seen = new Set([t.id])
    for (let next = top; next && !seen.has(next.id); next = above(next)) {
      seen.add(next.id)
      top = next
    }
    if (!top || top.id === t.id || above(top)) continue
    const kids = children.get(top.id)
    if (kids) kids.push(t)
    else children.set(top.id, [t])
    nested.add(t.id)
  }
  for (const kids of children.values()) kids.sort(startOrder)
  return { children, nested }
}

export const startedBy = (threads: Thread[], parent: string) =>
  threads.filter((t) => t.started_by === parent && t.id !== parent && !t.hidden_at).sort(startOrder)

export const standing = (t: Thread, live: Live): Live => (live === 'error' && t.settled_at ? 'idle' : live)

const groupOf = (t: Thread) => t.started_in ?? t.id

export function groupsOf(threads: Thread[]) {
  const groups = new Map<string, Thread[]>()
  for (const t of threads) {
    const group = groups.get(groupOf(t))
    if (group) group.push(t)
    else groups.set(groupOf(t), [t])
  }
  return [...groups.values()]
}

export function groupsWith(is: (s: Live) => boolean, threads: Thread[], live: LiveOf) {
  const open = new Set(threads.filter((t) => is(live(t))).map(groupOf))
  return threads.filter((t) => open.has(groupOf(t)))
}

export function groupLine(group: Thread[], live: LiveOf) {
  const all = group.length
  const busy = group.filter((t) => working(live(t))).length
  const ended = group.filter((t) => live(t) === 'idle').length
  const [n, word] = busy ? [busy, 'working'] : [ended, 'finished']
  return n === all ? `${all} ${all === 1 ? 'thread' : 'threads'} ${word}` : `${n} of ${all} threads ${word}`
}

const ROWS = 8

export type Unfolded = { group: string[]; rows: string[] }

const unfinishedFirst = (group: Thread[], live: LiveOf) => {
  const open = new Set(group.filter((t) => live(t) !== 'idle'))
  let room = ROWS - open.size
  return group.filter((t) => open.has(t) || room-- > 0).map((t) => t.id)
}

export function unfold(group: Thread[], live: LiveOf, was?: Unfolded): Unfolded {
  if (!was) return { group: group.map((t) => t.id), rows: unfinishedFirst(group, live) }
  const known = new Set(was.group)
  const news = group.filter((t) => !known.has(t.id)).map((t) => t.id)
  const now = new Set(group.map((t) => t.id))
  const stays = (id: string) => !news.length || now.has(id)
  const rows = was.rows.filter(stays)
  const listed = new Set(rows)
  const back = group.filter((t) => known.has(t.id) && !listed.has(t.id) && live(t) !== 'idle').map((t) => t.id)
  if (!news.length && !back.length) return was
  return { group: [...was.group.filter(stays), ...news], rows: [...rows, ...back, ...news] }
}

export type Ask = { live: LiveOf; unread: (t: Thread) => boolean; mine: (t: Thread) => boolean; open?: string }

const answersYou = (t: Thread, ask: Ask) => ask.live(t) === 'idle' && ask.mine(t) && ask.unread(t)

export function hasOwnRow(t: Thread, ask: Ask) {
  return t.id === ask.open || !!t.pinned_at || needsYou(ask.live(t)) || answersYou(t, ask)
}

export function familySettled(t: Thread, kids: Thread[], ask: Ask) {
  return !!t.settled_at && !kids.some((k) => ask.live(k) !== 'idle' || (!k.settled_at && hasOwnRow(k, ask)))
}
