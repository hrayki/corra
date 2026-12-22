import { createSignal } from 'solid-js'
import { poppedOut, sidebarCollapsed, sidebarWidth } from './layout'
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

const CHAT_MIN = 480
const sidebar = () => (sidebarCollapsed() ? 48 : sidebarWidth())
const [windowWidth, setWindowWidth] = createSignal(window.innerWidth)
const [windowHeight, setWindowHeight] = createSignal(window.innerHeight)
window.addEventListener('resize', () => {
  setWindowWidth(window.innerWidth)
  setWindowHeight(window.innerHeight)
})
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
  prefs.panelWidth.set(v)
}

const TEXT = 720
const SIDE_GAP = 24

export type Sides = 'none' | 'small' | 'full'

export function besideChat(): { sides: Sides; width: number } {
  const beside = panel() && !panelOverlays() ? panelWidth() : 0
  const chat = windowWidth() - (poppedOut() ? 0 : sidebar()) - beside
  const width = Math.min(264, (chat - TEXT) / 2 - SIDE_GAP)
  const covered = !!panel() && panelOverlays()
  if (windowWidth() < 768 || windowHeight() < 520 || covered || width < 128) return { sides: 'none', width: 0 }
  return { sides: width < 232 ? 'small' : 'full', width }
}
