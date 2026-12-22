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
  art?: string
}

export type ThemeInfo = {
  name: string
  modes: readonly ThemeMode[]
  swatches: Partial<Record<ThemeMode, SwatchColours>>
  credits?: Partial<Record<ThemeMode, string>>
}

export type SceneInfo = { file: string; front?: boolean; files?: string[] }

export type ShelfTheme = ThemeInfo & { id: string; version: string; files: Record<string, { size: number }>; scene?: SceneInfo }

export type Theme = ThemeInfo & { id: string } & Partial<Pick<ShelfTheme, 'version' | 'files' | 'scene'>>

const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v)

export const isShelfTheme = (v: unknown): v is ShelfTheme =>
  isObject(v) &&
  [v.id, v.version, v.name].every((x) => typeof x === 'string' && x !== '') &&
  Array.isArray(v.modes) &&
  v.modes.length > 0 &&
  v.modes.every((m) => (m === 'light' || m === 'dark') && isObject(v.swatches) && isObject(v.swatches[m])) &&
  isObject(v.files) &&
  (v.credits === undefined || (isObject(v.credits) && Object.values(v.credits).every((c) => typeof c === 'string')))

export const themeFile = (t: Pick<Theme, 'id' | 'version'>, name: string) => `/themes/${t.id}/${t.version}/${name}`
