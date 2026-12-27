import { createSignal } from 'solid-js'

export type ToastItem = {
  id: number
  tone: 'error' | 'info'
  message: string
  undo?: () => void
  of?: string
}

const SHOWN_MS = { error: 6000, info: 3500, undo: 8000 }

let nextToast = 1
const [toasts, setToasts] = createSignal<ToastItem[]>([])
const held = new Set<number>()
const over = new Set<number>()

export { toasts }

export function pushToast(message: string, tone: 'error' | 'info' = 'error', undo?: () => void, of?: string) {
  const id = nextToast++
  setToasts((list) => [...list.slice(-3), { id, tone, message, undo, of }])
  window.setTimeout(
    () => {
      if (held.has(id)) over.add(id)
      else dismissToast(id)
    },
    SHOWN_MS[undo ? 'undo' : tone],
  )
}

export function holdToast(id: number, hold: boolean) {
  if (hold) held.add(id)
  else if (held.delete(id) && over.has(id)) dismissToast(id)
}

export function dismissToast(id: number) {
  held.delete(id)
  over.delete(id)
  setToasts((list) => list.filter((t) => t.id !== id))
}

export function forgetUndo(of: string) {
  toasts()
    .filter((t) => t.of === of)
    .forEach((t) => dismissToast(t.id))
}

export function undoToast(id?: number): boolean {
  const t = toasts().findLast((t) => t.undo && (id === undefined || t.id === id))
  if (!t) return false
  dismissToast(t.id)
  t.undo!()
  return true
}
