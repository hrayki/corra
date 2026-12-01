import { createRoot, createSignal } from 'solid-js'
import type { Thread } from '../proto/Thread'
import { waitingSince } from './store'
import { waited } from './format'

export const now = createRoot(() => {
  const [n, setN] = createSignal(Date.now())
  setInterval(() => setN(Date.now()), 1000)
  return n
})

export function waitingWord(t: Thread): string {
  const since = waitingSince(t)
  return since ? `Waiting ${waited(now() - since)}` : 'Waiting'
}
