import type { AgentKind } from '../proto/AgentKind'
import type { Choice } from '../proto/Choice'
import type { OmarchyTheme } from '../../../desktop/src/shared/bridge.ts'

const PREFIX = 'corra:'

type Area = 'local' | 'session'

export type Pref<T> = { get(): T; set(value: T): void; clear(): void }

function storage(area: Area): Storage | null {
  try {
    return area === 'local' ? localStorage : sessionStorage
  } catch {
    return null
  }
}

function pref<T>(
  key: string,
  decode: (raw: string) => T | undefined,
  fallback: T,
  encode: (v: T) => string,
  area: Area = 'local',
): Pref<T> {
  const name = PREFIX + key
  return {
    get() {
      const raw = storage(area)?.getItem(name)
      if (raw == null) return fallback
      const v = decode(raw)
      return v === undefined ? fallback : v
    },
    set(value) {
      try {
        storage(area)?.setItem(name, encode(value))
      } catch (e) {
        console.warn(`couldn't save ${name}`, e)
      }
    },
    clear() {
      storage(area)?.removeItem(name)
    },
  }
}

const text = (raw: string) => raw
const optional = (key: string, area: Area = 'local') => pref<string | undefined>(key, text, undefined, (v) => v ?? '', area)
const number = (min: number, max: number) => (raw: string) => {
  const n = Number(raw)
  return Number.isFinite(n) && n >= min && n <= max ? n : undefined
}
const flag = (raw: string) => raw === '1'
const bit = (on: boolean) => (on ? '1' : '0')
const oneOf =
  <T extends string>(values: readonly T[]) =>
  (raw: string) =>
    values.find((v) => v === raw)

function json<T>(check: (v: unknown) => boolean) {
  return (raw: string): T | undefined => {
    try {
      const v: unknown = JSON.parse(raw)
      return check(v) ? (v as T) : undefined
    } catch {
      return undefined
    }
  }
}

const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v)
const isFlags = (v: unknown) => isObject(v) && Object.values(v).every((x) => typeof x === 'boolean')
const isChoices = (v: unknown) => Array.isArray(v) && v.every((c) => isObject(c) && typeof c.id === 'string')

export type Remembered = { model?: string; models?: Choice[]; modes?: Choice[] }
const isRemembered = (v: unknown) =>
  isObject(v) &&
  (v.model === undefined || typeof v.model === 'string') &&
  (v.models === undefined || isChoices(v.models)) &&
  (v.modes === undefined || isChoices(v.modes))

export type SavedImage = { name?: string; media_type: string; data: string }
export type Sending = { id: string; owner: string; text: string }
const isSending = (v: unknown) => Array.isArray(v) && v.every((s) => s && [s.id, s.owner, s.text].every((x) => typeof x === 'string'))
const isSavedImages = (v: unknown) =>
  Array.isArray(v) &&
  v.every(
    (e) =>
      Array.isArray(e) &&
      typeof e[0] === 'string' &&
      Array.isArray(e[1]) &&
      e[1].every(
        (i: unknown) =>
          isObject(i) &&
          typeof i.media_type === 'string' &&
          typeof i.data === 'string' &&
          (i.name === undefined || typeof i.name === 'string'),
      ),
  )

export type ThreadPlace = { bottom: true } | { anchor: string; offset: number }
const isThreadPlace = (v: unknown) =>
  isObject(v) && (v.bottom === true || (typeof v.anchor === 'string' && typeof v.offset === 'number' && Number.isFinite(v.offset)))
const isThreadPlaces = (v: unknown) => isObject(v) && Object.values(v).every(isThreadPlace)

export const MODES = ['auto', 'light', 'dark'] as const
export type ThemeChoice = (typeof MODES)[number]
const isOmarchy = (v: unknown) =>
  isObject(v) &&
  typeof v.name === 'string' &&
  (v.mode === 'light' || v.mode === 'dark') &&
  isObject(v.colors) &&
  Object.values(v.colors).every((c) => typeof c === 'string' && /^#[0-9a-f]{6}$/.test(c)) &&
  (v.font === undefined || typeof v.font === 'string') &&
  (v.rounding === undefined || (typeof v.rounding === 'number' && Number.isFinite(v.rounding)))
export const PANEL_TABS = ['diff', 'files', 'terminal', 'phone', 'threads'] as const
export type PanelTab = (typeof PANEL_TABS)[number]

export const prefs = {
  token: (hub: string) => optional(hub ? `token:${hub}` : 'token'),
  theme: pref<ThemeChoice>('theme', oneOf(MODES), 'auto', text),
  themeName: pref('theme-name', text, '', text),
  omarchy: pref<OmarchyTheme | null>('omarchy', json(isOmarchy), null, JSON.stringify),
  draft: (key: string) => pref('draft:' + key, text, '', text),
  sending: (key: string) => pref<Sending[]>('sending:' + key, json(isSending), [], JSON.stringify),
  draftImages: pref<[string, SavedImage[]][]>('draft-images', json(isSavedImages), [], JSON.stringify, 'session'),
  sidebarWidth: (min: number, max: number, fallback: number) => pref('sidebar-width', number(min, max), fallback, String),
  sidebarCollapsed: pref('sidebar-collapsed', flag, false, bit),
  sidebarFolded: pref<Record<string, boolean>>('sidebar-folded', json(isFlags), {}, JSON.stringify),
  sidebarNested: pref<Record<string, boolean>>('sidebar-nested', json(isFlags), {}, JSON.stringify),
  panelTab: pref<PanelTab>('panel-tab', oneOf(PANEL_TABS), 'diff', text),
  panelWidth: pref('panel-width', number(0, 10_000), 560, String),
  settingsPage: optional('settings-page'),
  usageRange: <T extends string>(values: readonly T[], fallback: T) => pref<T>('usage-range', oneOf(values), fallback, text),
  usageList: <T extends string>(values: readonly T[], fallback: T) => pref<T>('usage-list', oneOf(values), fallback, text),
  notifyOpen: pref('notify-open', flag, false, bit),
  lastNotice: pref<[string, number] | undefined>(
    'notified',
    json((v) => Array.isArray(v) && typeof v[0] === 'string' && typeof v[1] === 'number'),
    undefined,
    JSON.stringify,
  ),
  lastProject: optional('last-project'),
  lastAgent: optional('last-agent'),
  lastFolder: (project: string) => optional(`last-folder:${project}`),
  choices: (agent: AgentKind) => pref<Remembered>(`choices:${agent}`, json(isRemembered), {}, JSON.stringify),
  terminal: (thread: string) => optional(`terminal:${thread}`, 'session'),
  threadPlaces: pref<Record<string, ThreadPlace>>('thread-places', json(isThreadPlaces), {}, JSON.stringify),
  reloadedAt: pref('reloaded-at', number(0, Number.MAX_SAFE_INTEGER), 0, String, 'session'),
}
