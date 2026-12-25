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
  'header',
  'thread-card',
  'timeline',
  'content',
  'user-message',
  'code-block',
  'side-panel',
  'menu',
  'dialog',
  'command-palette',
]
const CARD = '[data-ui="agent-card"]'
const REQUEST = `[data-request][data-safe]:not(${CARD} *)`
const LOOK_FOR = [REQUEST, CARD, ...SURFACES.map((kind) => `[data-ui="${kind}"]`)].join()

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
    const box = el.checkVisibility({ contentVisibilityAuto: true }) && boxOf(el)
    if (!box || box[0] > innerWidth || box[1] > innerHeight || box[0] + box[2] < 0 || box[1] + box[3] < 0) continue
    const id = ids.get(el) ?? ++last
    ids.set(el, id)
    now.set(id, el)
    list.push({
      id,
      kind: el.matches(CARD) ? 'project-card' : (el.dataset.ui ?? 'request'),
      box,
      round: parseFloat(getComputedStyle(el).borderTopLeftRadius) || 0,
      within: boxOf(scrollerOf(el)) ?? [0, 0, innerWidth, innerHeight],
    })
  }
  shown = now
  return list
}

export function whenResized(changed: () => void) {
  const sizes = new WeakMap<Element, string>()
  const watched = new Set<Element>()
  const observer = new ResizeObserver((entries) => {
    let any = false
    for (const { target, borderBoxSize } of entries) {
      const size = `${borderBoxSize[0].inlineSize} ${borderBoxSize[0].blockSize}`
      any ||= sizes.has(target) && sizes.get(target) !== size
      sizes.set(target, size)
    }
    if (any) changed()
  })
  return {
    follow() {
      const now = new Set<Element>(shown.values())
      for (const el of watched) if (!now.has(el)) observer.unobserve(el)
      for (const el of now) if (!watched.has(el)) observer.observe(el)
      watched.clear()
      for (const el of now) watched.add(el)
    },
    stop: () => observer.disconnect(),
  }
}

const SAFE_EDGE = 2
const OFF_LIMITS = '[data-safe]:not(iframe), [data-ui="side-panel"], [data-ui="menu"], [data-ui="dialog"], [data-ui="thread-card"]'

type Edges = [left: number, top: number, right: number, bottom: number]

const without = ([l, t, r, b]: Edges, [x0, y0, x1, y1]: Edges): Edges[] => {
  if (x0 >= r || x1 <= l || y0 >= b || y1 <= t) return [[l, t, r, b]]
  const [top, bottom] = [Math.max(t, y0), Math.min(b, y1)]
  const parts: Edges[] = [
    [l, t, r, top],
    [l, bottom, r, b],
    [l, top, x0, bottom],
    [x1, top, r, bottom],
  ]
  return parts.filter(([x, y, right, low]) => right > x && low > y)
}

export function keepOff(front: HTMLElement) {
  const at = front.getBoundingClientRect()
  const apart: Edges[] = []
  for (const el of document.querySelectorAll(OFF_LIMITS)) {
    const r = el.getBoundingClientRect()
    if (!r.width || !r.height) continue
    const edges: Edges = [r.left - SAFE_EDGE, r.top - SAFE_EDGE, r.right + SAFE_EDGE, r.bottom + SAFE_EDGE]
    apart.push(...apart.reduce<Edges[]>((left, taken) => left.flatMap((e) => without(e, taken)), [edges]))
  }
  const holes = apart.map(([l, t, r, b]) => `M${l - at.x} ${t - at.y}h${r - l}v${b - t}h${l - r}z`)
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
