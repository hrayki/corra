import { createSignal } from 'solid-js'
import type { Thread } from '../proto/Thread'
import { spot, type Spot } from './spot'

const [renaming, setRenaming] = createSignal<Thread | null>(null)
const [settling, setSettling] = createSignal<{ thread: Thread; working: number } | null>(null)
const [moving, setMoving] = createSignal<Thread | null>(null)
const [askedAt, setAskedAt] = createSignal<Spot>()
const [paletteOpen, setPaletteOpen] = createSignal(false)
let handedOver = ''

export { renaming, settling, moving, askedAt, paletteOpen, setPaletteOpen }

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
  setAskedAt(spot())
  setRenaming(thread)
}

export function openSettle(thread: Thread, working: number) {
  setAskedAt(spot())
  setSettling({ thread, working })
}

export function openMove(thread: Thread) {
  setAskedAt(spot())
  setMoving(thread)
}

export const closeRename = () => setRenaming(null)
export const closeSettle = () => setSettling(null)
export const closeMove = () => setMoving(null)
