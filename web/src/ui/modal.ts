import { onCleanup } from 'solid-js'
import { useKeys } from '../lib/keymap'
import { route } from '../lib/nav'

const FOCUSABLE = 'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex="0"]'

let owed: Element | null = null

export function modal(el: HTMLElement) {
  const before = owed ?? document.activeElement
  owed = null
  const from = route()
  el.setAttribute('aria-modal', 'true')
  useKeys('dialog', (e) => {
    if (e.key !== 'Tab' || e.ctrlKey || e.altKey || e.metaKey) return false
    const all = [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((x) => x.tabIndex >= 0 && x.getClientRects().length)
    if (!all.length) return true
    const at = all.indexOf(document.activeElement as HTMLElement)
    const next = e.shiftKey ? (at <= 0 ? all.length - 1 : at - 1) : (at + 1) % all.length
    if (at >= 0 && next === at + (e.shiftKey ? -1 : 1)) return false
    all[next].focus()
    return true
  })
  onCleanup(() => {
    owed = before
    queueMicrotask(() => {
      if (owed !== before) return
      owed = null
      const at = document.activeElement
      if (route() !== from || (at && at !== document.body)) return
      if (before instanceof HTMLElement && before.isConnected) before.focus({ preventScroll: true })
    })
  })
}
