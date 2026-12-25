import { prOf, primaryBranch, totals } from './changes'
import { paired } from './catalog'
import { tokens } from './format'
import { machineLook, machineState, threadMachine } from './machines'
import { waitingWord } from './now'
import { liveStatus, state, threadWord } from './state'
import { isCompactCommand } from './timeline'

export type CheckTone = 'ok' | 'bad' | 'warn' | 'mute'

export function threadCwd(id: string): string {
  const cwd = state.threads[id]?.cwd ?? ''
  const home = threadMachine(id)?.info?.home
  return home && cwd.startsWith('~/') ? home + cwd.slice(1) : cwd
}

export function threadFacts(id: string) {
  const thread = () => state.threads[id]
  const machine = () => threadMachine(id)
  const removed = () => {
    const m = machine()
    return !!m && paired(m.provider) && (machineState(m) === 'removing' || machineState(m) === 'removed')
  }
  const awake = () => {
    const m = machine()
    return !!m && machineLook(m).tone === 'ok'
  }
  const compacting = () => {
    const t = state.views[id]?.turns.at(-1)
    if (!t || t.outcome) return false
    const last = t.entries.at(-1)
    return last?.type === 'item' && last.item.body.type === 'compaction' ? !last.item.done : isCompactCommand(t.input) && !t.entries.length
  }
  const word = () => {
    const t = thread()
    if (!t) return ''
    const w = threadWord(t, liveStatus(t), {
      compacting: compacting(),
      waited: liveStatus(t) === 'background' ? waitingWord(t) : undefined,
    })
    const m = machine()
    return m && !paired(m.provider) && machineLook(m).word === w ? '' : w
  }
  const context = () => {
    const c = state.live[id]?.context
    if (!c?.used_tokens) return undefined
    const full = c.window_tokens ? c.used_tokens / c.window_tokens : undefined
    return {
      used: tokens(c.used_tokens),
      window: c.window_tokens ? tokens(c.window_tokens).replace('.0', '') : undefined,
      full,
      hint: c.window_tokens
        ? `${c.used_tokens.toLocaleString()} of ${c.window_tokens.toLocaleString()} tokens of context (${Math.round(full! * 100)}%)`
        : `${c.used_tokens.toLocaleString()} tokens of context`,
    }
  }
  const pr = () => {
    const p = prOf(id)
    if (!p) return undefined
    const c = p.checks
    const open = p.draft ? 'Draft' : 'Open'
    const [tone, checks, short]: [CheckTone, string, string?] = !c?.total
      ? ['mute', open]
      : c.failing > 0
        ? ['bad', `${c.failing} failing`]
        : c.pending > 0
          ? ['warn', `${c.pending} running`]
          : ['ok', `${c.total}/${c.total} passed`, 'Passing']
    return { number: p.number, url: p.url, tone, checks: short ?? checks, title: `PR #${p.number}: ${p.title} (${checks})` }
  }
  return { thread, machine, removed, awake, word, context, pr, branch: () => primaryBranch(id)?.branch, changed: () => totals(id) }
}

export type ThreadFacts = ReturnType<typeof threadFacts>

export const checkDot: Record<CheckTone, string> = { ok: 'bg-ok', bad: 'bg-bad', warn: 'bg-warn pulse', mute: 'bg-faint' }
