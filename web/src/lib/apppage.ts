import { unwrap } from 'solid-js/store'
import type { AppPage } from '../proto/AppPage'
import type { PageRules } from '../proto/PageRules'
import type { JsonValue } from '../proto/serde_json/JsonValue'
import { hubOrigin } from './auth'
import { mode } from './theme'
import { call } from './transport'

const VERSION = '2026-01-26'
const AT_ONCE = 8
const LONGEST_MESSAGE = 20_000

const SECURE = /^(?:https|wss):\/\/(\*\.)?[a-z0-9.-]+(?::\d+)?$/i

const hostIn = (origin: string) =>
  origin
    .toLowerCase()
    .replace(/^[a-z-]+:\/\//, '')
    .replace(/[:/].*$/, '')

const ours = () => [location.href, hubOrigin()].map(hostIn).filter(Boolean)

export function allowed(origins: string[], own = ours()): string[] {
  return origins.filter((said) => {
    if (!SECURE.test(said)) return false
    const host = hostIn(said)
    return !own.some((mine) => (host.startsWith('*.') ? mine.endsWith(host.slice(1)) || mine === host.slice(2) : mine === host))
  })
}

const NONE: PageRules = { connect: [], resources: [], frames: [], base: [], permissions: [] }

export const rulesOf = (page: AppPage): PageRules => page.rules ?? NONE

export function policyOf(rules: PageRules, own = ours()): string {
  const or = (origins: string[]) => allowed(origins, own).join(' ') || "'none'"
  const from = allowed(rules.resources, own)
  const list = (...parts: string[]) => [...parts, ...from].join(' ')
  return [
    "default-src 'none'",
    list('script-src', "'unsafe-inline'", "'unsafe-eval'", 'blob:'),
    list('style-src', "'unsafe-inline'"),
    list('img-src', 'data:', 'blob:'),
    list('font-src', 'data:'),
    list('media-src', 'data:', 'blob:'),
    `connect-src ${or(rules.connect)}`,
    `frame-src ${or(rules.frames)}`,
    'worker-src blob:',
    `base-uri ${or(rules.base)}`,
    "form-action 'none'",
  ].join('; ')
}

export const framesOf = (rules: PageRules, own = ours()) => allowed(rules.frames, own).filter((o) => /^https:/i.test(o))

const ASKS: Record<string, { allow: string; what: string }> = {
  camera: { allow: 'camera', what: 'your camera' },
  microphone: { allow: 'microphone', what: 'your microphone' },
  geolocation: { allow: 'geolocation', what: 'where you are' },
  clipboardWrite: { allow: 'clipboard-write', what: 'your clipboard' },
}

export const wishesOf = (rules: PageRules) => rules.permissions.flatMap((p) => (Object.hasOwn(ASKS, p) ? [{ name: p, ...ASKS[p] }] : []))

const LOOKS: Record<string, string> = {
  '--color-background-primary': '--bg',
  '--color-background-secondary': '--panel',
  '--color-background-tertiary': '--raised',
  '--color-background-inverse': '--ink',
  '--color-text-primary': '--ink',
  '--color-text-secondary': '--mute',
  '--color-text-tertiary': '--faint',
  '--color-text-inverse': '--bg',
  '--color-text-danger': '--bad',
  '--color-text-success': '--ok',
  '--color-text-warning': '--warn',
  '--color-border-primary': '--line',
  '--color-border-secondary': '--line',
  '--color-border-danger': '--bad',
  '--color-border-success': '--ok',
  '--color-border-warning': '--warn',
  '--color-ring-primary': '--accent',
}

const SHAPES: Record<string, string> = {
  '--font-sans': 'ui-sans-serif, system-ui, sans-serif',
  '--font-mono': 'ui-monospace, Menlo, monospace',
  '--border-radius-sm': '4px',
  '--border-radius-md': '6px',
  '--border-radius-lg': '8px',
  '--border-radius-xl': '12px',
  '--border-width-regular': '1px',
}

function looks(): Record<string, string> {
  const now = getComputedStyle(document.documentElement)
  const colors = Object.entries(LOOKS).map(([name, from]) => [name, now.getPropertyValue(from).trim()])
  return { ...Object.fromEntries(colors.filter(([, v]) => v)), ...SHAPES }
}

export type Display = 'inline' | 'fullscreen'
export type Room = { width: number; height: number; display: Display }

const roomOf = ({ width, height, display }: Room) => ({
  displayMode: display,
  containerDimensions: display === 'fullscreen' ? { width, height } : { width, maxHeight: height },
})

const lookNow = () => ({ theme: mode(), styles: { variables: looks() } })

type Said = { jsonrpc?: unknown; id?: unknown; method?: unknown; params?: unknown }

export type PageHost = {
  page: () => AppPage
  thread: string
  seq: () => number | undefined
  room: () => Room
  granted: () => string[]
  say: (message: object) => void
  ready: () => void
  size: (height: number) => void
  link: (url: string) => Promise<boolean>
  write: (text: string) => Promise<boolean>
  display: (wanted: Display) => Display
}

class Refusal extends Error {
  readonly code: number
  constructor(code: number, message: string) {
    super(message)
    this.code = code
  }
}

const textOf = (params: Record<string, unknown>) => {
  const content = Array.isArray(params.content) ? (params.content as unknown[]) : []
  const texts = content.flatMap((c) => {
    const block = c as { type?: unknown; text?: unknown } | null
    return block?.type === 'text' && typeof block.text === 'string' ? [block.text] : []
  })
  return texts.join('\n\n').slice(0, LONGEST_MESSAGE).trim()
}

export function hostFor(host: PageHost) {
  let asking = 0
  let shownInput = false
  let shownEnd = false
  const notify = (method: string, params: object) => host.say({ jsonrpc: '2.0', method, params })

  const passOn = async (method: string, params: Record<string, unknown>) => {
    const seq = host.seq()
    if (seq === undefined) throw new Refusal(-32000, 'This page isn’t saved yet')
    if (asking >= AT_ONCE) throw new Refusal(-32000, 'Too many requests at once')
    asking++
    try {
      return await call({ op: 'page_ask', thread: host.thread, seq, method, params: params as JsonValue })
    } finally {
      asking--
    }
  }

  const answer = async (method: string, params: Record<string, unknown>): Promise<object> => {
    switch (method) {
      case 'ping':
        return {}
      case 'ui/initialize':
        return {
          protocolVersion: VERSION,
          hostInfo: { name: 'Corra', version: '1' },
          hostCapabilities: {
            openLinks: {},
            serverTools: {},
            serverResources: {},
            sandbox: {
              permissions: Object.fromEntries(host.granted().map((p) => [p, {}])),
              csp: {
                connectDomains: allowed(rulesOf(host.page()).connect),
                resourceDomains: allowed(rulesOf(host.page()).resources),
                frameDomains: framesOf(rulesOf(host.page())),
                baseUriDomains: allowed(rulesOf(host.page()).base),
              },
            },
          },
          hostContext: {
            ...lookNow(),
            ...roomOf(host.room()),
            availableDisplayModes: ['inline', 'fullscreen'],
            locale: navigator.language,
            timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
            platform: 'web',
          },
        }
      case 'ui/open-link': {
        const url = params.url
        if (typeof url !== 'string' || !/^https?:\/\//i.test(url) || !URL.canParse(url)) throw new Refusal(-32602, 'Not a web address')
        if (await host.link(url)) return {}
        throw new Refusal(-32000, 'The user didn’t open it')
      }
      case 'ui/message': {
        const text = textOf(params)
        if (!text) throw new Refusal(-32602, 'No text in it')
        if (await host.write(text)) return {}
        throw new Refusal(-32000, 'The user didn’t take it')
      }
      case 'ui/request-display-mode':
        return { mode: host.display(params.mode === 'fullscreen' ? 'fullscreen' : 'inline') }
      case 'tools/call':
      case 'resources/read': {
        const got = await passOn(method, params)
        if (got.error) throw new Refusal(got.error.code, got.error.message)
        return (got.result ?? {}) as object
      }
      default:
        throw new Refusal(-32601, `Corra doesn’t know ${method}`)
    }
  }

  return {
    hear(said: Said) {
      if (said?.jsonrpc !== '2.0' || typeof said.method !== 'string') return
      const params = (said.params && typeof said.params === 'object' ? said.params : {}) as Record<string, unknown>
      const { id, method } = said
      if (typeof id === 'string' || typeof id === 'number') {
        void answer(method, params).then(
          (result) => host.say({ jsonrpc: '2.0', id, result }),
          (e: unknown) => {
            const code = e instanceof Refusal ? e.code : -32000
            host.say({ jsonrpc: '2.0', id, error: { code, message: e instanceof Error ? e.message : String(e) } })
          },
        )
        return
      }
      if (method === 'ui/notifications/initialized') host.ready()
      if (method === 'ui/notifications/size-changed' && typeof params.height === 'number') host.size(params.height)
    },
    input() {
      if (shownInput) return
      shownInput = true
      const given = host.page().input
      notify('ui/notifications/tool-input', { arguments: given && typeof given === 'object' ? unwrap(given) : {} })
    },
    end(result: object | undefined) {
      if (shownEnd) return
      shownEnd = true
      if (result) notify('ui/notifications/tool-result', result)
      else notify('ui/notifications/tool-cancelled', { reason: 'The call ended without an answer' })
    },
    look: () => notify('ui/notifications/host-context-changed', lookNow()),
    resized: () => notify('ui/notifications/host-context-changed', roomOf(host.room())),
  }
}
