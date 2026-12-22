import { createSignal } from 'solid-js'
import { prefs } from './prefs'
import { bind, pressed } from './keymap'

export const SIDEBAR_MIN = 216
export const SIDEBAR_MAX = 440
const savedWidth = prefs.sidebarWidth(SIDEBAR_MIN, SIDEBAR_MAX, 268)

const [width, setWidthRaw] = createSignal(savedWidth.get())
const [collapsed, setCollapsedRaw] = createSignal(prefs.sidebarCollapsed.get())

export const sidebarWidth = width
export const sidebarCollapsed = collapsed

export function poppedOut(): boolean {
  return new URLSearchParams(location.search).has('popout')
}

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

bind('global', (e) => {
  if (!pressed(e, 'mod+b')) return false
  toggleSidebar()
  return true
})
