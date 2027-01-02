import { createSignal } from 'solid-js'
import { prefs, type ThemeChoice } from './prefs'
import { desktop } from './bridge'
import { toastHere } from './toast'
import { omarchyName, omarchyTokens, type OmarchyTheme } from './omarchy'
import { boxed } from './boxed'
import { isShelfTheme, themeFile, type ShelfTheme, type SwatchColours, type Theme, type ThemeMode } from '../themes'
import { CORRA } from '../themes/corra'

export type { SwatchColours, Theme, ThemeChoice, ThemeMode }

export const OMARCHY = 'omarchy'

const media = matchMedia('(prefers-color-scheme: dark)')

const [choice, setChoiceSignal] = createSignal<ThemeChoice>(prefs.theme.get())
const [picked, setPicked] = createSignal(prefs.themeName.get())
const [omarchy, setOmarchySignal] = createSignal<OmarchyTheme | null>(desktop() ? prefs.omarchy.get() : null)
const [current, setCurrent] = createSignal<Theme>(CORRA)
const [shelf, setShelf] = createSignal<ShelfTheme[]>([prefs.worn.get()].filter((t) => t !== null))
const [shelfState, setShelfState] = createSignal<'loading' | 'ready' | 'failed'>('loading')
const [fetching, setFetching] = createSignal<string>()
const [mode, setMode] = createSignal<ThemeMode>('light')
const [look, setLook] = createSignal(0)

export { choice, current as theme, mode, look, omarchy, shelfState, fetching }

export const chosen = () => fetching() ?? current().id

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
  const own: Theme[] = o ? [{ id: OMARCHY, name: 'Omarchy', modes: [o.mode], swatches: { [o.mode]: omarchySwatch(o) } }] : []
  return [CORRA, ...own, ...shelf()]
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
let sheet: CSSStyleSheet | undefined
let turn = 0
let lookNow = ''

const STARTS_WITHIN = 1500

async function styles(t: Theme): Promise<CSSStyleSheet | undefined> {
  if (!t.version) return undefined
  const res = await fetch(themeFile(t, 'theme.css'))
  if (!res.ok) throw new Error(`the hub answered ${res.status}`)
  return boxed(await res.text(), (name) => (t.files && name in t.files ? themeFile(t, name) : undefined))
}

function wear(t: Theme, m: ThemeMode, styled: CSSStyleSheet | undefined) {
  const root = document.documentElement
  for (const k of inline) root.style.removeProperty(k)
  const tokens = themeTokens(t)
  inline = Object.keys(tokens)
  for (const k of inline) root.style.setProperty(k, tokens[k])
  root.dataset.themeName = t.id
  root.dataset.theme = m
  document.adoptedStyleSheets = [...document.adoptedStyleSheets.filter((s) => s !== sheet), ...(styled ? [styled] : [])]
  sheet = styled
  setCurrent(t)
  setMode(m)
  const next = JSON.stringify([t.id, t.version, m, tokens])
  if (next === lookNow) return
  lookNow = next
  setLook((n) => n + 1)
}

async function apply(): Promise<void> {
  const mine = ++turn
  const list = themes()
  const wanted = list.find((x) => x.id === picked()) ?? (current().id === picked() && picked() !== OMARCHY ? current() : undefined)
  const t = wanted ?? (omarchy() ? list.find((x) => x.id === OMARCHY)! : CORRA)
  const c = choice()
  const m = t.modes.length === 1 ? t.modes[0] : c === 'auto' ? (media.matches ? 'dark' : 'light') : c
  if (t.id === current().id && t.version === current().version) {
    setFetching(undefined)
    return wear(t, m, sheet)
  }
  if (t.version) setFetching(t.id)
  let styled: CSSStyleSheet | undefined
  try {
    styled = await styles(t)
  } catch (e) {
    if (mine !== turn) return
    setFetching(undefined)
    throw e
  }
  if (mine !== turn) return
  setFetching(undefined)
  if (t.version) prefs.worn.set(t as ShelfTheme)
  else prefs.worn.clear()
  wear(t, m, styled)
}

const quietly = () => apply().catch((e) => console.warn("couldn't put the theme on", e))

export function setChoice(c: ThemeChoice) {
  prefs.theme.set(c)
  setChoiceSignal(c)
  void quietly()
}

export async function pickTheme(id: string): Promise<void> {
  prefs.themeName.set(id)
  setPicked(id)
  await apply()
}

export function putOn(t: Theme) {
  const tell = toastHere()
  pickTheme(t.id).catch((e) => {
    console.warn(`couldn't put on the ${t.id} theme`, e)
    tell(`Couldn't download the ${t.name} theme.`)
  })
}

export function takeOffTheme() {
  void pickTheme(CORRA.id)
}

const SPOT_GAP = 24
const SPOT_REACH = SPOT_GAP / 2
const NEARBY = [-SPOT_REACH, 0, SPOT_REACH]

type Spot = readonly [x: number, y: number]

const OPENED_BY_YOU = '[role="menu"], [role="dialog"], [role="listbox"], [role="tooltip"]'

const everythingFelt = new CSSStyleSheet()
everythingFelt.replaceSync('@layer guard { *, *::before, *::after { pointer-events: auto !important; transition: none !important } }')

function paints(el: Element): boolean {
  const own = getComputedStyle(el)
  const adds = (part: string) => !['none', 'normal'].includes(getComputedStyle(el, part).content)
  return (
    el.matches('iframe, img, svg, svg *, canvas, video') ||
    own.backgroundColor !== 'rgba(0, 0, 0, 0)' ||
    own.backgroundImage !== 'none' ||
    [...el.childNodes].some((n) => n instanceof Text && n.data.trim()) ||
    adds('::before') ||
    adds('::after')
  )
}

function coverOf(el: HTMLElement): (spot: Spot) => boolean {
  const box = el.getBoundingClientRect()
  const known = new Map<Element, boolean>()
  const covers = (over: Element) => {
    const was = known.get(over) ?? (paints(over) && !over.closest(OPENED_BY_YOU))
    known.set(over, was)
    return was
  }
  return ([x, y]) => {
    const stack = document.elementsFromPoint(box.left + x, box.top + y)
    const own = stack.findIndex((at) => el.contains(at))
    return own > 0 && stack.slice(0, own).some(covers)
  }
}

function coveredSpots(el: HTMLElement): Spot[] {
  const { width, height } = el.getBoundingClientRect()
  const covered = coverOf(el)
  const spots: Spot[] = []
  for (let y = SPOT_REACH; y < height; y += SPOT_GAP)
    for (let x = SPOT_REACH; x < width; x += SPOT_GAP) if (covered([x, y])) spots.push([x, y])
  return spots
}

export function hiddenByTheme(el: HTMLElement): boolean {
  const worn = sheet
  if (!worn) return false
  const seen = () => el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && el.getBoundingClientRect().height > 0
  const place = () => el.getBoundingClientRect().top
  const stood = place()
  const scrolled: [el: Element, top: number][] = []
  document.adoptedStyleSheets.push(everythingFelt)
  try {
    const spots = seen() ? coveredSpots(el) : undefined
    if (spots?.length === 0) return false
    for (let up = el.parentElement; up; up = up.parentElement) scrolled.push([up, up.scrollTop])
    worn.disabled = true
    if (!spots) return seen()
    for (const [up] of scrolled) up.scrollTop += place() - stood
    const covered = coverOf(el)
    return spots.some(([x, y]) => !NEARBY.some((dx) => NEARBY.some((dy) => covered([x + dx, y + dy]))))
  } finally {
    worn.disabled = false
    for (const [up, top] of scrolled) up.scrollTop = top
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== everythingFelt)
  }
}

export async function refreshShelf(): Promise<void> {
  try {
    const res = await fetch('/themes')
    if (!res.ok) throw new Error(`the hub answered ${res.status}`)
    const list: unknown = await res.json()
    setShelf((Array.isArray(list) ? list : []).filter(isShelfTheme).toSorted((a, b) => a.name.localeCompare(b.name)))
    setShelfState('ready')
  } catch (e) {
    setShelfState('failed')
    console.warn("couldn't list the themes", e)
    return
  }
  void quietly()
}

function useOmarchy(t: OmarchyTheme | null) {
  if (t) prefs.omarchy.set(t)
  else prefs.omarchy.clear()
  setOmarchySignal(t)
  void quietly()
}

if (new URLSearchParams(location.search).get('theme') === CORRA.id) {
  prefs.themeName.set(CORRA.id)
  setPicked(CORRA.id)
}

media.addEventListener('change', () => void quietly())
wear(CORRA, choice() === 'dark' || (choice() === 'auto' && media.matches) ? 'dark' : 'light', undefined)
export const themeReady = Promise.race([quietly(), new Promise<void>((done) => setTimeout(done, STARTS_WITHIN))])
void refreshShelf()

const d = desktop()
if (d) {
  d.omarchy.onTheme(useOmarchy)
  void d.omarchy.theme().then(useOmarchy, (e) => console.warn("couldn't read the Omarchy theme", e))
}
