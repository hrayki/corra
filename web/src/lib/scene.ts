export type Box = [x: number, y: number, width: number, height: number]
export type Happening = 'typed' | 'sent' | 'reply' | 'step' | 'done' | 'failed' | 'waiting'

export const frames = new Set<HTMLIFrameElement>()

export function tell(message: Record<string, unknown>) {
  for (const f of frames) f.contentWindow?.postMessage(message, '*')
}

export const boxOf = (el: Element | null | undefined): Box | undefined => {
  const r = el?.getBoundingClientRect()
  return r && r.width > 0 ? [r.x, r.y, r.width, r.height] : undefined
}

export function happened(name: Happening, el?: Element) {
  if (frames.size) requestAnimationFrame(() => tell({ type: 'event', name, box: boxOf(el) }))
}

const SURFACES = [
  'sidebar',
  'project-card',
  'composer',
  'thread-card',
  'message-list',
  'user-message',
  'code-block',
  'side-panel',
  'menu',
  'dialog',
  'command-palette',
]
const REQUEST = '[data-request][data-safe]'
const LOOK_FOR = [REQUEST, ...SURFACES.map((kind) => `[data-ui="${kind}"]`)].join()

export type Surface = { id: number; kind: string; box: Box; round: number; within: Box }

const ids = new WeakMap<Element, number>()
const scrollers = new WeakMap<Element, Element>()

function scrollerOf(el: Element): Element {
  const known = scrollers.get(el)
  if (known?.contains(el)) return known
  let up = el.parentElement
  while (up && !/auto|scroll/.test(getComputedStyle(up).overflowY)) up = up.parentElement
  const found = up ?? document.documentElement
  scrollers.set(el, found)
  return found
}

let last = 0
let shown = new Map<number, HTMLElement>()

export function surfaces(): Surface[] {
  const now = new Map<number, HTMLElement>()
  const list: Surface[] = []
  for (const el of document.querySelectorAll<HTMLElement>(LOOK_FOR)) {
    const box = boxOf(el)
    if (!box || box[0] > innerWidth || box[1] > innerHeight || box[0] + box[2] < 0 || box[1] + box[3] < 0) continue
    const id = ids.get(el) ?? ++last
    ids.set(el, id)
    now.set(id, el)
    list.push({
      id,
      kind: el.dataset.ui ?? 'request',
      box,
      round: parseFloat(getComputedStyle(el).borderTopLeftRadius) || 0,
      within: boxOf(scrollerOf(el)) ?? [0, 0, innerWidth, innerHeight],
    })
  }
  shown = now
  return list
}

const SAFE_EDGE = 2

export function keepOff(front: HTMLElement) {
  const at = front.getBoundingClientRect()
  const holes = [...document.querySelectorAll('[data-safe]:not(iframe)')].map((el) => {
    const r = el.getBoundingClientRect()
    const [x, y] = [r.x - at.x - SAFE_EDGE, r.y - at.y - SAFE_EDGE]
    return `M${x} ${y}h${r.width + SAFE_EDGE * 2}v${r.height + SAFE_EDGE * 2}h${-r.width - SAFE_EDGE * 2}z`
  })
  front.style.clipPath = holes.length ? `path(evenodd, "M0 0h${at.width}v${at.height}h${-at.width}z${holes.join('')}")` : ''
}

const LIMITS = { x: 24, y: 24, tilt: 4, glow: 1 }

export function moveSurface(id: unknown, by: unknown) {
  const el = typeof id === 'number' && shown.get(id)
  if (!el || typeof by !== 'object' || !by) return
  for (const [name, most] of Object.entries(LIMITS)) {
    const value: unknown = Reflect.get(by, name)
    if (typeof value === 'number' && Number.isFinite(value)) {
      el.style.setProperty(`--scene-${name}`, String(Math.round(Math.max(-most, Math.min(most, value)) * 1000) / 1000))
    }
  }
}
