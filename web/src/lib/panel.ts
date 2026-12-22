import { createSignal } from 'solid-js'
import { bind, pressed } from './keymap'
import { collapseSidebar, poppedOut, sidebarCollapsed, sidebarWidth } from './layout'
import { route } from './nav'
import { prefs } from './prefs'

export type Panel =
  | { kind: 'diff'; turn?: string; file?: string }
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

export function lastTab(): Panel {
  return { kind: prefs.panelTab.get() }
}

export function openFile(ref: { path: string; line?: number }) {
  setPanel({ kind: 'files', path: ref.path, line: ref.line })
}

const PANE_MIN = 360
const CHAT_WANTS = 480
const RAIL = 48
const [windowWidth, setWindowWidth] = createSignal(window.innerWidth)
window.addEventListener('resize', () => setWindowWidth(window.innerWidth))
export { windowWidth }

const panelShown = () => !!panel() && route().kind === 'thread'

export function sidebarMost() {
  return panelShown() ? windowWidth() - 2 * PANE_MIN : Infinity
}

const crowded = () => windowWidth() >= 768 && !poppedOut() && sidebarWidth() > sidebarMost()

export const sidebarFolded = () => sidebarCollapsed() || crowded()

export function toggleSidebar() {
  const show = sidebarFolded()
  if (crowded()) setPanel(null)
  collapseSidebar(!show)
}

bind('global', (e) => {
  if (!pressed(e, 'mod+b')) return false
  toggleSidebar()
  return true
})

function fitted(w: number) {
  const sidebar = poppedOut() ? 0 : sidebarFolded() ? RAIL : sidebarWidth()
  return Math.max(PANE_MIN, Math.min(w, windowWidth() - sidebar - CHAT_WANTS))
}

export const panelWidth = () => fitted(panelWidthSignal())

export function setPanelWidth(w: number) {
  const v = fitted(w)
  setPanelWidthSignal(v)
  prefs.panelWidth.set(v)
}
