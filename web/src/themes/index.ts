export type ThemeMode = 'light' | 'dark'

export type ThemeInfo = {
  name: string
  modes: readonly ThemeMode[]
}

export type Theme = ThemeInfo & { id: string }

const found = import.meta.glob<{ default: ThemeInfo }>('./*/index.ts', { eager: true })

export const THEMES: readonly Theme[] = Object.entries(found)
  .map(([file, m]) => ({ ...m.default, id: file.split('/')[1] }))
  .sort((a, b) => Number(b.id === 'corra') - Number(a.id === 'corra') || a.name.localeCompare(b.name))

const styles = import.meta.glob('./*/theme.css')

export function loadThemeStyles(id: string): Promise<unknown> {
  return styles[`./${id}/theme.css`]?.() ?? Promise.resolve()
}
