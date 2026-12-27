import { batch } from 'solid-js'
import type { Thread } from '../proto/Thread'
import { setState, state } from './state'
import { forgetUndo } from './toast'
import { call } from './transport'
import { go } from './nav'

type Change = { title?: string; pinned?: boolean; settled?: boolean; hidden?: boolean }
type Shown = Pick<Thread, 'title' | 'pinned_at' | 'settled_at' | 'hidden_at'>

const since = (on: boolean) => (on ? Date.now() : undefined)

export async function changeThread(thread: string, change: Change): Promise<void> {
  const next: Partial<Shown> = {
    ...(change.title !== undefined && { title: change.title }),
    ...(change.pinned !== undefined && { pinned_at: since(change.pinned) }),
    ...(change.settled !== undefined && { settled_at: since(change.settled) }),
    ...(change.hidden !== undefined && { hidden_at: since(change.hidden) }),
  }
  const keys = Object.keys(next) as (keyof Shown)[]
  const before = { ...state.threads[thread] }
  const show = (from: Partial<Shown>, only: (key: keyof Shown) => boolean = () => true) =>
    batch(() => keys.filter(only).forEach((key) => setState('threads', thread, key, from[key])))
  if (state.threads[thread]) show(next)
  if (change.hidden === false) forgetUndo(thread)
  try {
    await call({ op: 'update_thread', thread, ...change })
  } catch (e) {
    if (state.threads[thread]) show(before, (key) => state.threads[thread]![key] === next[key])
    throw e
  }
}

let forking = false

export async function forkThread(thread: string, turn?: string): Promise<void> {
  if (forking) return
  forking = true
  try {
    go({ kind: 'thread', id: (await call({ op: 'fork_thread', thread, turn })).id })
  } finally {
    forking = false
  }
}
