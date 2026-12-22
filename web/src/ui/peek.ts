import { createEffect, createSignal, onCleanup } from 'solid-js'
import { escapeCloses } from '../lib/keymap'

const OPEN_MS = 120
const CLOSE_MS = 200

export function createPeek() {
  const [open, setOpen] = createSignal(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let held = false
  const later = (value: boolean, ms: number) => {
    clearTimeout(timer)
    timer = setTimeout(() => (value || !held) && setOpen(value), ms)
  }
  let root: HTMLElement | undefined
  onCleanup(() => clearTimeout(timer))
  escapeCloses(open, () => setOpen(false))
  createEffect(() => {
    if (!open()) return
    const away = (e: PointerEvent) => {
      if (!held && e.target instanceof Node && !root?.contains(e.target)) setOpen(false)
    }
    window.addEventListener('pointerdown', away, true)
    onCleanup(() => window.removeEventListener('pointerdown', away, true))
  })
  return {
    open,
    root: (el: HTMLElement) => (root = el),
    toggle: () => {
      clearTimeout(timer)
      setOpen(!open())
    },
    hold: (on: boolean) => {
      held = on
      if (!on) later(false, CLOSE_MS)
    },
    pointer: {
      onPointerEnter: (e: PointerEvent) => e.pointerType === 'mouse' && later(true, OPEN_MS),
      onPointerLeave: (e: PointerEvent) => e.pointerType === 'mouse' && later(false, CLOSE_MS),
    },
  }
}

export type Peek = ReturnType<typeof createPeek>
