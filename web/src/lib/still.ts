import { onCleanup } from 'solid-js'
import { watchKeys } from './keymap'

const STILL_MS = 1000
const READ_MS = 500
const LOOK_MS = 100
const MISSED_MS = 500
const MOVED_PX = 1.5

const FREE = '[data-free] *, [data-free], [aria-pressed], [aria-expanded]'
const NAMED = '[data-names]'

type Place = { text: string; at: number[]; since: number }

export type Still = { ready: () => boolean; showNames: () => boolean }

const spot = (el: Element) => {
  const r = el.getBoundingClientRect()
  return [r.x, r.y, r.width, r.height]
}

const onTop = (el: Element, x: number, y: number) => {
  const top = document.elementFromPoint(x, y)
  return !!top && el.contains(top)
}

function inView(el: Element): boolean {
  const text = document.createRange()
  text.selectNodeContents(el)
  const lines = [...text.getClientRects()].filter((r) => r.width > 0 && r.height > 0)
  return (
    lines.length > 0 &&
    lines.every((r) => [r.left + 1, r.left + r.width / 2, r.right - 1].every((x) => onTop(el, x, r.top + 1) && onTop(el, x, r.bottom - 1)))
  )
}

export function answersOnlyWhenStill(card: HTMLElement): Still {
  const placed = new Map<HTMLButtonElement, Place>()
  const read = new Set<string>()
  const reading = new Map<string, number>()
  let looked = performance.now()
  let press: { button: Element; counts: boolean } | undefined

  const buttons = () => [...card.querySelectorAll('button')].filter((b) => !b.matches(FREE))
  const names = () => [...card.querySelectorAll<HTMLElement>(NAMED)]
  const unread = () => names().filter((n) => !read.has(n.dataset.names!))
  const guarded = (e: Event) => {
    const button = e.target instanceof Element ? e.target.closest('button') : null
    return button && card.contains(button) && !button.matches(FREE) ? button : null
  }

  const readNames = (now: number, missed: boolean) => {
    const left = unread()
    const shown = new Set(document.hidden ? [] : left.filter(inView).map((n) => n.dataset.names!))
    for (const name of new Set(left.map((n) => n.dataset.names!))) {
      if (!shown.has(name) || missed) reading.delete(name)
      if (!shown.has(name)) continue
      const from = reading.get(name) ?? now
      reading.set(name, from)
      if (now - from >= READ_MS) read.add(name)
    }
  }

  const look = () => {
    const now = performance.now()
    const missed = now - looked > MISSED_MS
    looked = now
    readNames(now, missed)
    const there = buttons()
    for (const gone of [...placed.keys()].filter((b) => !there.includes(b))) placed.delete(gone)
    const around = spot(card)
    for (const button of there) {
      const at = [...around, ...spot(button)]
      const [x, y, width, height] = at.slice(4)
      const seen = !document.hidden && onTop(button, x + width / 2, y + height / 2)
      const text = seen ? `${card.textContent}\n${button.textContent}` : ''
      const before = placed.get(button)
      const moved = !before || before.text !== text || before.at.some((n, i) => Math.abs(n - at[i]) > MOVED_PX)
      if (missed || moved) placed.set(button, { text, at, since: now })
      const waits = !active(button)
      if (button.hasAttribute('data-waits') === waits) continue
      button.toggleAttribute('data-waits', waits)
      if (waits) button.setAttribute('aria-disabled', 'true')
      else button.removeAttribute('aria-disabled')
    }
  }

  const active = (button: HTMLButtonElement) => {
    const p = placed.get(button)
    return !!p?.text && performance.now() - p.since >= STILL_MS && unread().length === 0
  }

  const counts = (button: HTMLButtonElement) => {
    look()
    return active(button)
  }

  const showNames = () => {
    const [first] = unread()
    first?.scrollIntoView({ block: 'center' })
    return !!first
  }

  const began = (e: Event) => {
    if (e instanceof KeyboardEvent && e.repeat) return
    const button = guarded(e)
    press = button ? { button, counts: counts(button) } : undefined
  }
  const dropped = () => (press = undefined)

  const clicked = (e: MouseEvent) => {
    const button = guarded(e)
    const from = press
    press = undefined
    if (!button) return
    const started = from ? from.button === button && from.counts : e.detail === 0
    if (started && counts(button)) return
    e.preventDefault()
    e.stopImmediatePropagation()
    showNames()
  }

  card.addEventListener('pointerdown', began, true)
  card.addEventListener('pointercancel', dropped, true)
  card.addEventListener('click', clicked, true)
  const changes = new MutationObserver(look)
  changes.observe(card, { childList: true, subtree: true, characterData: true })
  document.addEventListener('visibilitychange', look)
  const timer = setInterval(look, LOOK_MS)
  const unwatch = watchKeys(began)
  onCleanup(() => {
    unwatch()
    changes.disconnect()
    clearInterval(timer)
    document.removeEventListener('visibilitychange', look)
  })
  look()

  return {
    showNames,
    ready: () => {
      look()
      const visible = buttons().filter((b) => placed.get(b)?.text)
      return visible.length > 0 && visible.every(active)
    },
  }
}
