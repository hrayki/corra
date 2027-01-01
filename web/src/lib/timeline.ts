import type { StoredEvent } from '../proto/StoredEvent'
import type { ItemBody } from '../proto/ItemBody'
import type { InputPart } from '../proto/InputPart'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentRequest } from '../proto/AgentRequest'
import type { RequestResponse } from '../proto/RequestResponse'
import type { TurnOutcome } from '../proto/TurnOutcome'
import type { Delta } from '../proto/Delta'
import type { NoticeLevel } from '../proto/NoticeLevel'
import type { Choice } from '../proto/Choice'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { FoldBlock } from '../proto/FoldBlock'
import type { FoldRange } from '../proto/FoldRange'
import type { AccessAsk } from '../proto/AccessAsk'
import type { AccessEnd } from '../proto/AccessEnd'

export type ItemView = {
  id: string
  parent?: string
  seq?: number
  body: ItemBody
  done: boolean
  at?: number
  ended?: number
  live?: string
  liveInput?: string
  unread?: boolean
}

export type RequestView = {
  id: string
  request: AgentRequest
  response?: RequestResponse
  answered?: number
  ended?: { at: number; why: AccessEnd }
}

export type FoldView = {
  turn: string
  steps: number
  tools: string[]
  ranges: FoldRange[]
}

export type FoldEntry = { type: 'fold'; fold: FoldView }

export type Entry =
  | { type: 'item'; item: ItemView }
  | { type: 'request'; request: RequestView }
  | { type: 'notice'; level: NoticeLevel; text: string; ts: number }
  | { type: 'compacted'; trigger?: string; pre_tokens?: number; duration_ms?: number }
  | FoldEntry

export type TurnView = {
  id: string
  seq?: number
  input: InputPart[]
  cause?: string
  settings: AgentSettings
  started: number
  entries: Entry[]
  after: Entry[]
  outcome?: TurnOutcome
  error?: string
  summary?: string
  sessionLost?: boolean
  resetsAt?: number
  ended?: number
  anchored?: boolean
  by?: string
  unread?: boolean
}

export const ACCESS = 'access.request'

function isAsk(v: unknown): v is AccessAsk {
  return !!v && typeof v === 'object' && 'things' in v && Array.isArray(v.things) && 'hours' in v && 'why' in v
}

export function accessAsk(r: AgentRequest): AccessAsk | undefined {
  if (r.type !== 'hub_action' || r.action !== ACCESS) return undefined
  const input: unknown = r.input
  return isAsk(input) ? input : undefined
}

export const isSaid = (e: Entry) => e.type === 'item' && e.item.body.type === 'user_message'

export const unanswered = (t: TurnView) => !t.outcome && t.entries.every(isSaid)

export type ThreadView = {
  lastSeq: number
  partial?: boolean
  sessionId?: string
  model?: string
  models?: Choice[]
  efforts?: Choice[]
  modes?: Choice[]
  permissionMode?: string
  harness?: HarnessInfo
  slashCommands: string[]
  preface: Entry[]
  turns: TurnView[]
}

export function secretAnswer({ request, response }: RequestView): { name: string; given: boolean } | undefined {
  if (request.type !== 'hub_action' || request.action !== 'secret.request') return undefined
  if (!response || response.type === 'cancelled') return undefined
  const input: unknown = request.input
  const name = input && typeof input === 'object' && 'name' in input ? String(input.name) : ''
  return { name, given: response.type === 'allow' }
}

export const isWork = (e: Entry) =>
  (e.type === 'item' && (e.item.body.type === 'tool_call' || e.item.body.type === 'reasoning' || e.item.body.type === 'todos')) ||
  (e.type === 'request' && !!e.request.response && !accessAsk(e.request.request) && !secretAnswer(e.request)) ||
  e.type === 'fold'

export const foldKey = (fold: { turn: string; ranges: FoldRange[] }) =>
  `${fold.turn}:${fold.ranges.map((r) => `${r.from_seq}-${r.to_seq}`).join(',')}`

const isThought = (e: Entry) => e.type === 'item' && e.item.body.type === 'reasoning'

export const isCompaction = (e: Entry) => e.type === 'compacted' || (e.type === 'item' && e.item.body.type === 'compaction')

export const isCompactCommand = (input: InputPart[]) =>
  input.length === 1 && input[0].type === 'text' && input[0].text.trim() === '/compact'

const NOTE = '[corra] '

export function hubNote(input: InputPart[]): string | null {
  const only = input.length === 1 ? input[0] : undefined
  return only?.type === 'text' && only.text.startsWith(NOTE) ? only.text.slice(NOTE.length) : null
}

export type Note = { tone?: 'done' | 'error' | 'waiting'; title: string; what: string; thread?: string; body: string }

const ABOUT_THREAD = /^The thread "(.*)" in .+? \(([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})\) ([^]+)$/
const SAYS: [RegExp, Note['tone'], string][] = [
  [/^finished its turn\.?/, 'done', 'finished'],
  [/^was stopped mid-turn\.?/, undefined, 'was stopped'],
  [/^stopped with an error[.:]? ?/, 'error', 'failed'],
  [/^is waiting for the user[.:]? ?/, 'waiting', 'needs you'],
]
const ROOM = 90

export function readNote(text: string): Note {
  const cut = text.indexOf('\n\n')
  const head = cut < 0 ? text : text.slice(0, cut)
  const rest = cut < 0 ? '' : text.slice(cut + 2).replace(/^Its last message:\n\n/, '')
  const [, title, thread, said] = ABOUT_THREAD.exec(head) ?? []
  if (!thread) {
    const fits = head.length <= ROOM * 1.5 && !head.includes('\n')
    return { title: '', what: head, body: fits ? rest : text }
  }
  const [starts, tone, word] = SAYS.find(([says]) => says.test(said)) ?? []
  const more = starts ? said.replace(starts, '').trim() : said
  const short = more.length <= ROOM && !more.includes('\n') && tone !== 'done'
  const what = [word, short && more.replace(/\.$/, '')].filter(Boolean).join(': ') || 'has news'
  const kept = short || more.startsWith('threads.read') || more.startsWith('Use threads.read') ? '' : more
  return { tone, title, what, thread, body: [kept, rest].filter(Boolean).join('\n\n') }
}

export function openRequest(v?: ThreadView): RequestView | undefined {
  let access: RequestView | undefined
  for (const t of v?.turns ?? []) {
    for (const e of [...t.entries, ...t.after]) {
      if (e.type !== 'request' || e.request.response) continue
      if (accessAsk(e.request.request)) access ??= e.request
      else if (!t.outcome || t.after.includes(e)) return e.request
    }
  }
  return access
}

export function askedBy(v: ThreadView | undefined, request: AgentRequest): string | undefined {
  if (request.type !== 'tool_approval' || !request.tool_call) return undefined
  const items = (v?.turns ?? []).flatMap((t) => [...t.entries, ...t.after]).flatMap((e) => (e.type === 'item' ? [e.item] : []))
  const parent = items.find((i) => i.id === request.tool_call)?.parent
  const agent = parent && items.find((i) => i.id === parent)
  if (!agent || agent.body.type !== 'tool_call') return undefined
  return agent.body.subagent?.description || 'unnamed'
}

export type Part = { type: 'entry'; entry: Entry } | { type: 'work'; entries: Entry[] }

export function parts(entries: Entry[], done: boolean): Part[] {
  const work = entries.map(isWork)
  if (done) for (let i = entries.length - 2; i >= 0; i--) work[i] ||= entries[i].type === 'notice' && work[i + 1]
  const out: Part[] = []
  let from = 0
  const tuck = () => {
    const last = out.at(-1)
    if (!done || out.length - from < 2 || last?.type !== 'work' || !last.entries.every(isThought)) return
    out.pop()
    const before = out.slice(from).findLast((p) => p.type === 'work')
    if (before) before.entries.push(...last.entries)
    else out.splice(from, 0, last)
  }
  entries.forEach((entry, i) => {
    const run = out.at(-1)
    if (!work[i]) {
      const splits = isSaid(entry) || isCompaction(entry)
      if (splits) tuck()
      out.push({ type: 'entry', entry })
      if (splits) from = out.length
    } else if (run?.type === 'work') run.entries.push(entry)
    else out.push({ type: 'work', entries: [entry] })
  })
  tuck()
  return out
}

export const emptyView = (): ThreadView => ({ lastSeq: 0, slashCommands: [], preface: [], turns: [] })

function findTurn(v: ThreadView, id: string): TurnView | undefined {
  for (let i = v.turns.length - 1; i >= 0; i--) if (v.turns[i].id === id) return v.turns[i]
  return undefined
}

function ensureTurn(v: ThreadView, id: string, ts: number): TurnView {
  let t = findTurn(v, id)
  if (!t) {
    t = { id, input: [], settings: {}, started: ts, entries: [], after: [] }
    v.turns.push(t)
  }
  return t
}

function turnOf(v: ThreadView, id: string, ts: number): TurnView | undefined {
  return v.partial ? findTurn(v, id) : ensureTurn(v, id, ts)
}

function insertFold(t: TurnView, entry: FoldEntry, at: number) {
  let seen = 0
  let index = t.entries.length
  for (let i = 0; i < t.entries.length; i++) {
    const e = t.entries[i]
    if (e.type === 'fold') continue
    if (e.type === 'item' && e.item.parent) continue
    if (seen === at) {
      index = i
      break
    }
    seen++
  }
  t.entries.splice(index, 0, entry)
}

export function buildView(events: StoredEvent[], partial: boolean, folds: FoldBlock[] = []): ThreadView {
  const v = emptyView()
  v.partial = partial
  for (const e of events) apply(v, e)
  if (folds.length) {
    const ordered = folds
      .map((f) => ({ f, turn: v.turns.findIndex((t) => t.id === f.turn), at: f.at }))
      .filter((x) => x.turn >= 0)
      .sort((a, b) => a.turn - b.turn || a.at - b.at)
    for (const { f } of ordered) {
      const t = v.turns.find((x) => x.id === f.turn)
      if (!t) continue
      insertFold(t, { type: 'fold', fold: { turn: f.turn, steps: f.steps, tools: f.tools, ranges: f.ranges } }, f.at)
    }
  }
  return v
}

function findItem(t: TurnView, id: string): ItemView | undefined {
  for (let i = t.entries.length - 1; i >= 0; i--) {
    const e = t.entries[i]
    if (e.type === 'item' && e.item.id === id) return e.item
  }
  return undefined
}

function moveItemToEnd(t: TurnView, id: string) {
  for (let i = t.entries.length - 1; i >= 0; i--) {
    const e = t.entries[i]
    if (e.type === 'item' && e.item.id === id) {
      if (i !== t.entries.length - 1) t.entries.push(...t.entries.splice(i, 1))
      return
    }
  }
}

function lastTurn(v: ThreadView): TurnView | undefined {
  return v.turns[v.turns.length - 1]
}

export function apply(v: ThreadView, e: StoredEvent) {
  if (e.seq <= v.lastSeq) return
  v.lastSeq = e.seq
  switch (e.kind) {
    case 'session':
      if (e.harness && v.harness && e.harness.kind !== v.harness.kind) {
        v.models = undefined
        v.efforts = undefined
        v.modes = undefined
      }
      v.sessionId = e.session_id
      v.model = e.model
      v.slashCommands = e.slash_commands
      if (e.models?.length) v.models = e.models
      if (e.efforts?.length) v.efforts = e.efforts
      if (e.modes?.length) v.modes = e.modes
      v.permissionMode = e.permission_mode
      if (e.harness) v.harness = e.harness
      break
    case 'turn_started': {
      const t = ensureTurn(v, e.turn, e.ts)
      t.seq = e.seq
      t.input = e.input
      t.cause = e.cause
      t.settings = e.settings
      t.started = e.ts
      break
    }
    case 'item_started':
    case 'item_completed': {
      const t = turnOf(v, e.turn, e.ts)
      if (!t) break
      const done = e.kind === 'item_completed'
      const existing = findItem(t, e.item.id)
      const { id, parent, ...rest } = e.item
      const body = rest as ItemBody
      if (body.type === 'user_message' && id === `${t.id}:input`)
        for (const other of v.turns) if (other !== t) other.entries = other.entries.filter((x) => !(x.type === 'item' && x.item.id === id))
      if (existing) {
        existing.seq = e.seq
        existing.body = body
        existing.done = done
        if (done) {
          existing.ended ??= e.ts
          existing.live = undefined
          existing.liveInput = undefined
          if (body.type === 'agent_message' || body.type === 'reasoning') moveItemToEnd(t, id)
        }
      } else {
        if (body.type === 'user_message' && id === `${t.id}:input` && t.input.length > 0) break
        t.entries.push({
          type: 'item',
          item: { id, parent: parent ?? undefined, seq: e.seq, body, done, at: e.ts, ended: done ? e.ts : undefined },
        })
      }
      break
    }
    case 'request': {
      const t = turnOf(v, e.turn, e.ts)
      if (!t) break
      const into = t.outcome ? t.after : t.entries
      into.push({ type: 'request', request: { id: e.id, request: e.request } })
      break
    }
    case 'request_resolved': {
      for (let i = v.turns.length - 1; i >= 0; i--) {
        const r = [...v.turns[i].entries, ...v.turns[i].after].find((x) => x.type === 'request' && x.request.id === e.id)
        if (r && r.type === 'request') {
          if (e.response.type === 'cancelled' && e.response.why) {
            r.request.response ??= { type: 'cancelled' }
            r.request.ended = { at: e.ts, why: e.response.why }
          } else {
            r.request.response = e.response
            r.request.answered = e.ts
          }
          break
        }
      }
      break
    }
    case 'turn_completed': {
      const t = turnOf(v, e.turn, e.ts)
      if (!t) break
      t.outcome = e.outcome
      t.error = e.error
      t.summary = e.summary
      t.sessionLost = e.session_lost
      t.resetsAt = e.resets_at
      t.ended = e.ts
      t.anchored = !!e.anchor
      t.by = v.harness?.name
      for (const x of t.entries)
        if (x.type === 'item') {
          x.item.live = undefined
          x.item.liveInput = undefined
        }
      break
    }
    case 'notice': {
      const t = lastTurn(v)
      const entry: Entry = { type: 'notice', level: e.level, text: e.text, ts: e.ts }
      const into = !t ? v.preface : t.outcome ? t.after : t.entries
      const last = into[into.length - 1]
      if (last?.type === 'notice' && last.level === e.level && last.text === e.text) break
      into.push(entry)
      break
    }
    case 'compacted': {
      const t = lastTurn(v)
      const entry: Entry = { type: 'compacted', trigger: e.trigger, pre_tokens: e.pre_tokens, duration_ms: e.duration_ms }
      if (t) t.entries.push(entry)
      else v.preface.push(entry)
      break
    }
    case 'checkpoint':
      break
    case 'unread': {
      for (const t of v.turns) {
        if (`${t.id}:input` === e.item) t.unread = true
        const it = findItem(t, e.item)
        if (it) it.unread = true
      }
      break
    }
    case 'settings_changed':
    case 'status':
      break
  }
}

const saidBefore = (b: ItemBody) => (b.type === 'agent_message' ? b.text : '')

export function applyDelta(v: ThreadView, turn: string, item: string, parent: string | undefined, d: Delta) {
  const t = turnOf(v, turn, Date.now())
  if (!t) return
  let it = findItem(t, item)
  if (!it) {
    if (d.type !== 'tool_input' && !d.text) return
    const body: ItemBody =
      d.type === 'reasoning'
        ? { type: 'reasoning', text: '' }
        : d.type === 'tool_input'
          ? { type: 'tool_call', name: '', input: null, status: 'running' }
          : { type: 'agent_message', text: '' }
    it = { id: item, parent, body, done: false }
    t.entries.push({ type: 'item', item: it })
  }
  if (it.done) return
  if (d.type === 'tool_input') it.liveInput = (it.liveInput ?? '') + d.json
  else {
    if (!d.text) return
    it.live = (it.live ?? saidBefore(it.body)) + d.text
    moveItemToEnd(t, item)
  }
}

export function patchItemDetail(v: ThreadView, itemId: string, body: ItemBody): boolean {
  for (let i = v.turns.length - 1; i >= 0; i--) {
    const it = findItem(v.turns[i], itemId)
    if (it) {
      it.body = body
      return true
    }
  }
  return false
}
