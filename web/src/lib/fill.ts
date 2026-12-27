import { isSaid, parts, type Entry, type TurnView } from './timeline.ts'

export const BLOCK = 8
export const WHOLE = Infinity

export type Held = ReadonlyMap<string, number>
export const NONE: Held = new Map()

const LINE = 110
const LINE_PX = 20
const PART_PX = 36

const least = (e: Entry) => {
  if (!isSaid(e) || e.type !== 'item' || e.item.body.type !== 'agent_message') return PART_PX
  return PART_PX + Math.floor(e.item.body.text.length / LINE) * LINE_PX
}

const partsOf = (t: TurnView) =>
  parts(
    t.entries.filter((e) => !(e.type === 'item' && e.item.parent)),
    !!t.outcome,
  )

export const blocksOf = (count: number) => Math.ceil(count / BLOCK)

export function heldBack(turns: readonly TurnView[], room: number): Held {
  const held = new Map<string, number>()
  let left = room
  for (const t of turns.toReversed()) {
    if (left <= 0) {
      held.set(t.id, WHOLE)
      continue
    }
    const all = partsOf(t)
    let from = all.length
    while (from > 0 && left > 0) {
      const p = all[--from]
      left -= p.type === 'entry' ? least(p.entry) : PART_PX
    }
    const blocks = Math.floor(from / BLOCK)
    if (blocks > 0) held.set(t.id, blocks)
    left -= PART_PX
  }
  return held
}

export function oneMore(held: Held, turns: readonly TurnView[]): Held {
  const next = new Map(held)
  const t = turns.findLast((t) => next.has(t.id))
  if (!t) return NONE
  const was = next.get(t.id)!
  const now = Math.min(was, blocksOf(partsOf(t).length)) - 1
  if (now > 0) next.set(t.id, now)
  else next.delete(t.id)
  return next
}
