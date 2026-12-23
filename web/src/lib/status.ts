import type { ThreadStatus } from '../proto/ThreadStatus'

export type Live = ThreadStatus | 'background' | 'asks'

export type Shown = Live | 'done'

const URGENCY: Shown[] = ['waiting', 'error', 'asks', 'done']

export function shownStatus(status: Live, unread: boolean, active: boolean, settled = false): Shown {
  if (status === 'error' && settled) return 'idle'
  return status === 'idle' && unread && !active ? 'done' : status
}

export function needsYou(s: Shown) {
  return URGENCY.includes(s)
}

export function mostUrgent(shown: Shown[]): Shown | undefined {
  return URGENCY.find((s) => shown.includes(s))
}

export function holdsTurn(s: ThreadStatus) {
  return s === 'running' || s === 'waiting' || s === 'starting'
}

export function working(s: Shown) {
  return s === 'running' || s === 'starting' || s === 'background'
}

export const statusTone: Record<Shown, string> = {
  waiting: 'text-warn',
  asks: 'text-warn',
  error: 'text-bad',
  running: 'text-accent',
  starting: 'text-accent',
  done: 'text-done',
  background: 'text-mute',
  idle: '',
}

const WORD: Record<Shown, string> = {
  idle: '',
  done: 'Done',
  background: 'Waiting',
  starting: 'Starting',
  running: 'Working',
  waiting: 'Needs you',
  asks: 'Asks for access',
  error: 'Failed',
}

export type WordContext = { limited?: boolean; compacting?: boolean; waited?: string; settled?: boolean }

export function statusWord(s: Shown, c: WordContext = {}): string {
  if (s === 'error' && c.limited) return 'Limited'
  if (s === 'running' && c.compacting) return 'Compacting'
  if (s === 'background' && c.waited) return c.waited
  if (s === 'idle' && c.settled) return 'Settled'
  return WORD[s]
}

export type Tone = 'ok' | 'warn' | 'bad' | 'accent' | 'off'

export const toneText: Record<Tone, string> = {
  ok: 'text-ok',
  warn: 'text-warn',
  bad: 'text-bad',
  accent: 'text-accent',
  off: 'text-mute',
}
