import { createSignal } from 'solid-js'
import { sidebarCollapsed, sidebarWidth } from './layout'
import { prefs } from './prefs'

export type Panel =
  | { kind: 'diff'; file?: string }
  | { kind: 'files'; path?: string; line?: number }
  | { kind: 'terminal' }
  | { kind: 'phone' }
  | { kind: 'agent'; tool: string }
  | { kind: 'threads' }

const [panel, setPanelSignal] = createSignal<Panel | null>(null)
const [panelWidthSignal, setPanelWidthSignal] = createSignal(prefs.panelWidth.get())
export { panel }

export function setPanel(p: Panel | null) {
  if (p && p.kind !== 'agent') prefs.panelTab.set(p.kind)
  setPanelSignal(p)
}

export function panelForAnotherThread() {
  const p = panel()
  if (windowWidth() < 768) return setPanelSignal(null)
  if (p?.kind === 'agent') setPanelSignal(lastTab())
  else if (p?.kind === 'files' || p?.kind === 'diff') setPanelSignal({ kind: p.kind })
}

export function lastTab(): Panel {
  return { kind: prefs.panelTab.get() }
}

export function openFile(ref: { path: string; line?: number }) {
  setPanel({ kind: 'files', path: ref.path, line: ref.line })
}

const CHAT_MIN = 480
const sidebar = () => (sidebarCollapsed() ? 48 : sidebarWidth())
const [windowWidth, setWindowWidth] = createSignal(window.innerWidth)
window.addEventListener('resize', () => setWindowWidth(window.innerWidth))
export { windowWidth }

export function panelWidth() {
  return Math.max(360, Math.min(panelWidthSignal(), windowWidth() - sidebar() - CHAT_MIN))
}

export function panelOverlays() {
  return windowWidth() >= 768 && windowWidth() - sidebar() - CHAT_MIN < 360
}

export function panelCovers() {
  return windowWidth() < 768 || panelOverlays()
}

export function setPanelWidth(w: number) {
  const v = Math.max(360, Math.min(w, windowWidth() - sidebar() - CHAT_MIN))
  setPanelWidthSignal(v)
  prefs.panelWidth.set(v)
}
