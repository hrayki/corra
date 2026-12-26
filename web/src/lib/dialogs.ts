import { createSignal } from 'solid-js'
import type { Thread } from '../proto/Thread'

const [renaming, setRenaming] = createSignal<Thread | null>(null)
const [settling, setSettling] = createSignal<{ thread: Thread; working: number } | null>(null)
const [moving, setMoving] = createSignal<Thread | null>(null)
const [paletteOpen, setPaletteOpen] = createSignal(false)
let handedOver = ''

export { renaming, settling, setSettling, moving, setMoving, paletteOpen, setPaletteOpen }

export function openPaletteWith(query: string) {
  handedOver = query
  setPaletteOpen(true)
}

export function takePaletteQuery() {
  const query = handedOver
  handedOver = ''
  return query
}

export function openRename(thread: Thread) {
  setRenaming(thread)
}

export function closeRename() {
  setRenaming(null)
}
