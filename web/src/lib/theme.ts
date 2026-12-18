import { createSignal } from 'solid-js'
import { prefs, type ThemeChoice } from './prefs'
import { desktop } from './bridge'
import { omarchyName, omarchyTokens, type OmarchyTheme } from './omarchy'
import { THEMES, loadThemeStyles, type SwatchColours, type Theme, type ThemeMode } from '../themes'

export type { SwatchColours, Theme, ThemeChoice, ThemeMode }

export const OMARCHY = 'omarchy'

const media = matchMedia('(prefers-color-scheme: dark)')

const [choice, setChoiceSignal] = createSignal<ThemeChoice>(prefs.theme.get())
const [picked, setPicked] = createSignal(prefs.themeName.get())
const [omarchy, setOmarchySignal] = createSignal<OmarchyTheme | null>(desktop() ? prefs.omarchy.get() : null)
const [current, setCurrent] = createSignal<Theme>(THEMES[0])
const [mode, setMode] = createSignal<ThemeMode>('light')
const [look, setLook] = createSignal(0)

export { choice, current as theme, mode, look, omarchy }

const omarchySwatch = (o: OmarchyTheme): SwatchColours => {
  const tokens = omarchyTokens(o)
  return {
    bg: tokens['--bg'],
    panel: tokens['--panel'],
    raised: tokens['--raised'],
    line: tokens['--line'],
    ink: tokens['--ink'],
    mute: tokens['--mute'],
    faint: tokens['--faint'],
    accent: tokens['--accent'],
  }
}

export const themes = (): Theme[] => {
  const o = omarchy()
  return o ? [...THEMES, { id: OMARCHY, name: 'Omarchy', modes: [o.mode], swatches: { [o.mode]: omarchySwatch(o) } }] : [...THEMES]
}

export const themeDetail = (t: Theme) => {
  const o = omarchy()
  return t.id === OMARCHY && o ? omarchyName(o.name) : undefined
}

export const themeTokens = (t: Theme): Record<string, string> => {
  const o = omarchy()
  return t.id === OMARCHY && o ? omarchyTokens(o) : {}
}

export const themeSwatch = (t: Theme, mode: ThemeMode): SwatchColours => {
  const swatch = t.swatches[mode] ?? t.swatches[t.modes[0]]
  if (!swatch) throw new Error(`the ${t.id} theme has no swatch colours`)
  return swatch
}

let inline: string[] = []
const styleLoads = new Map<string, Promise<void>>()

function loadStyles(id: string): Promise<void> {
  const cached = styleLoads.get(id)
  if (cached) return cached
  const load = Promise.resolve()
    .then(() => loadThemeStyles(id))
    .then(
      () => {},
      (e) => {
        styleLoads.delete(id)
        console.warn(`couldn't load the ${id} theme stylesheet`, e)
      },
    )
  styleLoads.set(id, load)
  return load
}

function apply(): Promise<void> {
  const list = themes()
  const t = list.find((x) => x.id === picked()) ?? list.find((x) => x.id === (omarchy() ? OMARCHY : 'corra')) ?? list[0]
  const c = choice()
  const m = t.modes.length === 1 ? t.modes[0] : c === 'auto' ? (media.matches ? 'dark' : 'light') : c
  const root = document.documentElement
  for (const k of inline) root.style.removeProperty(k)
  const tokens = themeTokens(t)
  inline = Object.keys(tokens)
  for (const k of inline) root.style.setProperty(k, tokens[k])
  root.dataset.themeName = t.id
  root.dataset.theme = m
  setCurrent(t)
  setMode(m)
  setLook((n) => n + 1)
  return loadStyles(t.id)
}

export function setChoice(c: ThemeChoice) {
  prefs.theme.set(c)
  setChoiceSignal(c)
  void apply()
}

export function pickTheme(id: string) {
  prefs.themeName.set(id)
  setPicked(id)
  void apply()
}

function useOmarchy(t: OmarchyTheme | null) {
  if (t) prefs.omarchy.set(t)
  else prefs.omarchy.clear()
  setOmarchySignal(t)
  void apply()
}

media.addEventListener('change', () => void apply())
export const themeReady = apply()

const d = desktop()
if (d) {
  d.omarchy.onTheme(useOmarchy)
  void d.omarchy.theme().then(useOmarchy, (e) => console.warn("couldn't read the Omarchy theme", e))
}
