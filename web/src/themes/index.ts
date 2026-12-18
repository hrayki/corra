export type ThemeMode = 'light' | 'dark'

export type SwatchColours = {
  bg: string
  panel: string
  raised: string
  line: string
  ink: string
  mute: string
  faint: string
  accent: string
}

export type ThemeInfo = {
  name: string
  modes: readonly ThemeMode[]
  swatches: Partial<Record<ThemeMode, SwatchColours>>
}

export type Theme = ThemeInfo & { id: string }

const found = import.meta.glob<{ default: ThemeInfo }>('./*/index.ts', { eager: true })
const values = import.meta.glob('./*/values.css')
const styles = import.meta.glob('./*/theme.css')

export const THEMES: readonly Theme[] = Object.entries(found)
  .map(([file, m]) => ({ ...m.default, id: file.split('/')[1] }))
  .sort((a, b) => Number(b.id === 'corra') - Number(a.id === 'corra') || a.name.localeCompare(b.name))

export function loadThemeStyles(id: string): Promise<unknown> {
  return Promise.all([values[`./${id}/values.css`]?.(), styles[`./${id}/theme.css`]?.()])
}
