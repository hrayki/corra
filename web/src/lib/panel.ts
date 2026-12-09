import { createSignal } from 'solid-js'
import { sidebarCollapsed, sidebarWidth } from './layout'

export type Panel =
  | { kind: 'diff'; turn?: string; file?: string }
  | { kind: 'files'; path?: string; line?: number }
  | { kind: 'terminal' }
  | { kind: 'agent'; tool: string }
  | { kind: 'swarm' }

const TAB = 'corra_panel_tab'
const [panel, setPanelSignal] = createSignal<Panel | null>(null)
const [panelWidthSignal, setPanelWidthSignal] = createSignal(Number(localStorage.getItem('corra_panel_w')) || 560)
export { panel }

export function setPanel(p: Panel | null) {
  if (p && p.kind !== 'agent') localStorage.setItem(TAB, p.kind)
  setPanelSignal(p)
}

export function lastTab(): Panel {
  const t = localStorage.getItem(TAB)
  return { kind: t === 'files' || t === 'terminal' || t === 'swarm' ? t : 'diff' }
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

export function setPanelWidth(w: number) {
  const v = Math.max(360, Math.min(w, windowWidth() - sidebar() - CHAT_MIN))
  setPanelWidthSignal(v)
  localStorage.setItem('corra_panel_w', String(v))
}
