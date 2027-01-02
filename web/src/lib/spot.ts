export type Box = { x: number; y: number; w: number; h: number }
export type Spot = { el: Element | null; box: Box; point?: { dx: number; dy: number } }

const PRESSES = new Set(['click', 'change', 'submit'])
let given: { at: Spot | undefined } | undefined

export const boxOf = (el: Element): Box => {
  const r = el.getBoundingClientRect()
  return { x: r.left, y: r.top, w: r.width, h: r.height }
}

export const spotOf = (el: Element): Spot => ({ el, box: boxOf(el) })

export function spotAt(x: number, y: number, el: Element | null): Spot {
  const r = el?.getBoundingClientRect()
  return { el, box: { x, y, w: 0, h: 0 }, point: r && { dx: x - r.left, dy: y - r.top } }
}

export function from<T>(at: Spot | undefined, act: () => T): T {
  const was = given
  given = { at }
  try {
    return act()
  } finally {
    given = was
  }
}

export function spot(): Spot | undefined {
  if (given) return given.at
  const e = typeof window === 'undefined' ? undefined : window.event
  if (!e || !PRESSES.has(e.type) || !(e.target instanceof Element)) return undefined
  return spotOf(e.target.closest('button, a, label, summary, select, [role="button"]') ?? e.target)
}

function inView(el: Element, { x, y, w, h }: Box): boolean {
  if (!el.isConnected || !el.checkVisibility()) return false
  let [left, top, right, bottom] = [0, 0, window.innerWidth, window.innerHeight]
  for (let up = el.parentElement; up; up = up.parentElement) {
    if (getComputedStyle(up).overflowY === 'visible') continue
    const r = up.getBoundingClientRect()
    left = Math.max(left, r.left)
    top = Math.max(top, r.top)
    right = Math.min(right, r.right)
    bottom = Math.min(bottom, r.bottom)
  }
  return x + w >= left && x <= right && y + h >= top && y <= bottom
}

export function boxNow(s: Spot): Box {
  if (!s.el) return s.box
  const r = boxOf(s.el)
  const now = s.point ? { x: r.x + s.point.dx, y: r.y + s.point.dy, w: 0, h: 0 } : r
  if (inView(s.el, now)) s.box = now
  return s.box
}
