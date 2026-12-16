import { createSignal } from 'solid-js'
import type { Thread } from '../proto/Thread'

const [renaming, setRenaming] = createSignal<Thread | null>(null)
const [paletteOpen, setPaletteOpen] = createSignal(false)

export { renaming, paletteOpen, setPaletteOpen }

export function openRename(thread: Thread) {
  setRenaming(thread)
}

export function closeRename() {
  setRenaming(null)
}
