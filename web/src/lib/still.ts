import { onCleanup } from 'solid-js'
import { watchKeys } from './keymap'

const STILL_MS = 1000
const LOOK_MS = 100
const MISSED_MS = 500

const FREE = '[aria-pressed], [aria-expanded]'

type Seen = { looks: string; since: number }

export type Still = { ready: () => boolean }

export function answersOnlyWhenStill(card: HTMLElement): Still {
  const seen = new Map<HTMLButtonElement, Seen>()
  let looked = performance.now()
  let press: { button: Element; counts: boolean } | undefined

  const buttons = () => [...card.querySelectorAll('button')].filter((b) => !b.matches(FREE))
  const guarded = (e: Event) => {
    const button = e.target instanceof Element ? e.target.closest('button') : null
    return button && card.contains(button) && !button.matches(FREE) ? button : null
  }

  const looksOf = (button: HTMLButtonElement, around: string) => {
    const r = button.getBoundingClientRect()
    const top = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)
    if (document.hidden || !top || !button.contains(top)) return ''
    return `${around} ${Math.round(r.x)} ${Math.round(r.y)} ${Math.round(r.width)} ${Math.round(r.height)} ${button.textContent}`
  }

  const look = () => {
    const now = performance.now()
    const missed = now - looked > MISSED_MS
    looked = now
    const r = card.getBoundingClientRect()
    const around = `${Math.round(r.x)} ${Math.round(r.y)} ${Math.round(r.width)} ${Math.round(r.height)} ${card.textContent}`
    const there = buttons()
    for (const gone of [...seen.keys()].filter((b) => !there.includes(b))) seen.delete(gone)
    for (const button of there) {
      const looks = looksOf(button, around)
      const before = seen.get(button)
      if (missed || !before || before.looks !== looks) seen.set(button, { looks, since: now })
      const waits = !active(button)
      if (button.hasAttribute('data-waits') === waits) continue
      button.toggleAttribute('data-waits', waits)
      if (waits) button.setAttribute('aria-disabled', 'true')
      else button.removeAttribute('aria-disabled')
    }
  }

  const active = (button: HTMLButtonElement) => {
    const s = seen.get(button)
    return !!s?.looks && performance.now() - s.since >= STILL_MS
  }

  const counts = (button: HTMLButtonElement) => {
    look()
    return active(button)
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
    ready: () => {
      look()
      const visible = buttons().filter((b) => seen.get(b)?.looks)
      return visible.length > 0 && visible.every(active)
    },
  }
}
