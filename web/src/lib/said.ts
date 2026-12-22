import type { InputPart } from '../proto/InputPart.ts'
import type { Said } from '../proto/Said.ts'
import { hubNote, isCompactCommand, type TurnView } from './timeline.ts'

export type Message = Pick<Said, 'item' | 'text'> & { at?: number; seq?: number }

function words(input: InputPart[]): string {
  if (hubNote(input) !== null || isCompactCommand(input)) return ''
  return input
    .flatMap((p) => (p.type === 'text' ? [p.text] : []))
    .join(' ')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 200)
}

export function saidIn(t: TurnView): Message[] {
  const first = `${t.id}:input`
  const out: Message[] = [{ item: first, text: words(t.input), at: t.started }]
  for (const e of [...t.entries, ...t.after]) {
    if (e.type !== 'item' || e.item.body.type !== 'user_message' || e.item.parent || e.item.id === first) continue
    out.push({ item: e.item.id, text: words(e.item.body.content), at: e.item.at })
  }
  return out.filter((s) => s.text)
}

export function withEarlier(all: Said[], loaded: Message[]): Message[] {
  const here = new Set(loaded.map((m) => m.item))
  const from = loaded.find((m) => m.at)?.at ?? Infinity
  return [...all.filter((m) => !here.has(m.item) && m.at <= from), ...loaded]
}
