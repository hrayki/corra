import { createSignal } from 'solid-js'
import { prefs, type ThemeChoice } from './prefs'

export type { ThemeChoice }

const [choice, setChoiceSignal] = createSignal<ThemeChoice>(prefs.theme.get())
const [mode, setMode] = createSignal<'light' | 'dark'>('light')
export { choice, mode }

const media = matchMedia('(prefers-color-scheme: dark)')

function apply() {
  const c = choice()
  const m = c === 'light' || c === 'dark' ? c : media.matches ? 'dark' : 'light'
  document.documentElement.dataset.theme = m
  setMode(m)
}

export function setChoice(c: ThemeChoice) {
  prefs.theme.set(c)
  setChoiceSignal(c)
  apply()
}

media.addEventListener('change', apply)
apply()
