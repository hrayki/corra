import type { ItemView, ThreadView, TurnView } from './timeline'
import type { Subagent } from '../proto/Subagent'
import type { BackgroundWork } from '../proto/BackgroundWork'
import { canonicalToolName } from './toolnames.ts'

export type AgentState = 'running' | 'done' | 'failed' | 'stopped'

export type AgentInfo = {
  id: string
  description: string
  kind?: string
  prompt: string
  background: boolean
  model?: string
  effort?: string
  tokens?: number
  tools: number
  took?: number
  state: AgentState
  started?: number
  ended?: number
  result?: string
  latest?: ItemView
}

type ToolBody = Extract<ItemView['body'], { type: 'tool_call' }>
type InfoBody = Extract<ItemView['body'], { type: 'agent_info' }>

export function subagentOf(it: ItemView): Subagent | undefined {
  const b = it.body
  if (b.type !== 'tool_call') return undefined
  if (b.subagent) return b.subagent
  if (b.name !== 'Agent' && b.name !== 'Task') return undefined
  const s = (k: string) => text(field(b, k))
  return {
    description: s('description') ?? 'Agent',
    prompt: s('prompt') ?? '',
    kind: s('subagent_type'),
    model: s('model'),
    effort: s('effort'),
    background: field(b, 'run_in_background') === true,
  }
}

export const isAgentCall = (it: ItemView) => subagentOf(it) !== undefined

export function startedThread(it: ItemView): string | undefined {
  const b = it.body
  if (b.type !== 'tool_call' || canonicalToolName(b.name) !== 'corra.threads_start' || b.status !== 'completed') return undefined
  try {
    const v = JSON.parse(b.output?.text ?? '') as { thread?: unknown }
    return typeof v.thread === 'string' ? v.thread : undefined
  } catch {
    return undefined
  }
}

export const runningHere = (it: ItemView) =>
  isAgentCall(it) && (it.body as ToolBody).status === 'running' && subagentOf(it)?.background !== true

export const isTaskCall = (it: ItemView) =>
  isAgentCall(it) || (it.body.type === 'tool_call' && it.body.name === 'Bash' && field(it.body, 'run_in_background') === true)

function field(b: ToolBody, k: string): unknown {
  const i = b.input
  return i && typeof i === 'object' && !Array.isArray(i) ? (i as Record<string, unknown>)[k] : undefined
}

export function runningWork(live: { work?: BackgroundWork[]; agents?: string[] } | undefined): BackgroundWork[] | undefined {
  if (!live) return undefined
  if (live.work) return live.work
  return live.agents?.map((id) => ({ id, kind: 'agent' }))
}

const TRAILER = /\n*agentId: [\s\S]*$/
const RECEIPT = /^Async agent launched successfully/

export const isAgentStep = (k: ItemView) => !k.id.startsWith('task:') && k.body.type !== 'agent_info'

const text = (v: unknown) => (typeof v === 'string' && v ? v : undefined)

export function agentInfo(it: ItemView, kids: ItemView[], running: string[] | undefined, now: number): AgentInfo {
  const b = it.body as ToolBody
  const sub = subagentOf(it)
  const meta = kids.find((k) => k.body.type === 'agent_info')?.body as InfoBody | undefined
  const background = meta?.background ?? (sub?.background === true || RECEIPT.test(b.output?.text ?? ''))
  const task = kids.find((k) => k.id.startsWith('task:'))
  const steps = kids.filter(isAgentStep)
  const info: AgentInfo = {
    id: it.id,
    description: sub?.description || 'Agent',
    kind: meta?.kind ?? sub?.kind,
    prompt: sub?.prompt ?? '',
    background,
    model: meta?.model ?? sub?.model,
    effort: sub?.effort,
    tokens: meta?.tokens,
    tools: meta?.tool_uses ?? steps.filter((k) => k.body.type === 'tool_call').length,
    took: meta?.duration_ms ?? undefined,
    state: 'running',
    started: it.at,
    latest: steps.at(-1),
  }
  if (background) {
    if (running?.includes(it.id)) return info
    if (task) {
      info.ended = task.at
      if (task.body.type === 'task_result') {
        const s = task.body.status
        info.state = s === 'completed' ? 'done' : s === 'failed' ? 'failed' : s === 'stopped' || s === 'killed' ? 'stopped' : 'done'
        info.result = task.body.summary ?? (task.body.text || undefined)
      } else {
        const text = task.body.type === 'agent_message' ? task.body.text : undefined
        const m = text?.match(/^Background (?:agent|command)[^:]*? (completed|failed|stopped|killed)(?:: ([\s\S]*))?/)
        info.state = m?.[1] === 'completed' ? 'done' : m?.[1] === 'failed' ? 'failed' : m ? 'stopped' : 'done'
        info.result = m?.[2]
      }
    } else if (running && !running.includes(it.id) && now - (it.at ?? now) > 10_000) {
      info.state = 'stopped'
    }
    return info
  }
  if (b.status === 'running') return info
  info.ended = it.ended
  info.state = b.status === 'completed' ? 'done' : b.status === 'denied' ? 'stopped' : 'failed'
  info.result = b.output?.text.replace(TRAILER, '').trim() || undefined
  return info
}

export function kidsOf(t: TurnView): Map<string, ItemView[]> {
  const m = new Map<string, ItemView[]>()
  for (const e of t.entries)
    if (e.type === 'item' && e.item.parent) {
      const l = m.get(e.item.parent) ?? []
      l.push(e.item)
      m.set(e.item.parent, l)
    }
  return m
}

export function findCall(v: ThreadView | undefined, id: string): { turn: TurnView; item: ItemView } | undefined {
  if (!v) return undefined
  for (let i = v.turns.length - 1; i >= 0; i--)
    for (const e of v.turns[i].entries) if (e.type === 'item' && e.item.id === id) return { turn: v.turns[i], item: e.item }
  return undefined
}
