import { createSignal } from 'solid-js'
import { prefs } from './prefs'

export const SIDEBAR_MIN = 216
export const SIDEBAR_MAX = 440
const savedWidth = prefs.sidebarWidth(SIDEBAR_MIN, SIDEBAR_MAX, 268)

const [width, setWidthRaw] = createSignal(savedWidth.get())
const [collapsed, setCollapsedRaw] = createSignal(prefs.sidebarCollapsed.get())

export const sidebarWidth = width
export const sidebarCollapsed = collapsed

export function setSidebarWidth(w: number) {
  const v = Math.round(Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, w)))
  setWidthRaw(v)
  savedWidth.set(v)
}

export function toggleSidebar(on?: boolean) {
  const v = on ?? !collapsed()
  setCollapsedRaw(v)
  prefs.sidebarCollapsed.set(v)
}

window.addEventListener('keydown', (e) => {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'b') {
    e.preventDefault()
    toggleSidebar()
  }
})
