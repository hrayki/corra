import { createEffect, onCleanup, untrack } from 'solid-js'
import { loadRecent, warmThread } from './feed'
import { parse } from './route'
import { state, synced } from './state'

const DWELL_MS = 30
const QUIET_MS = 1500

function threadUnder(e: Event) {
  const link = e.target instanceof Element ? e.target.closest('a[href^="#/t/"]') : null
  const to = link && parse(link.getAttribute('href')!)
  return to?.kind === 'thread' ? to.id : undefined
}

export function loadThreadsEarly() {
  let over: string | undefined
  let dwell: ReturnType<typeof setTimeout> | undefined
  const enter = (e: PointerEvent) => {
    const id = threadUnder(e)
    if (id === over) return
    over = id
    clearTimeout(dwell)
    if (id && e.pointerType === 'mouse') dwell = setTimeout(() => warmThread(id), DWELL_MS)
  }
  const now = (e: Event) => {
    const id = threadUnder(e)
    if (id) warmThread(id)
  }
  document.addEventListener('pointerover', enter, { passive: true })
  document.addEventListener('pointerdown', now, { passive: true })
  document.addEventListener('focusin', now)
  createEffect(() => {
    if (!synced()) return
    const timer = setTimeout(() => {
      const open = Object.values(untrack(() => state.threads)).filter((t) => !t.settled_at && !t.hidden_at)
      void loadRecent(open.sort((a, b) => b.updated_at - a.updated_at).map((t) => t.id))
    }, QUIET_MS)
    onCleanup(() => clearTimeout(timer))
  })
  onCleanup(() => {
    clearTimeout(dwell)
    document.removeEventListener('pointerover', enter)
    document.removeEventListener('pointerdown', now)
    document.removeEventListener('focusin', now)
  })
}
