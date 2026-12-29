import { useKeys, type Layer } from '../lib/keymap'
import { givesFocusBack } from './focus'

const FOCUSABLE =
  'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), iframe, [tabindex="0"]'

const typing = (el: Element | null) => !!el?.matches('input, textarea, select, [contenteditable="true"]')

export function keepsTab(el: HTMLElement, layer: Layer = 'dialog') {
  el.setAttribute('aria-modal', 'true')
  useKeys(layer, (e) => {
    if (e.key !== 'Tab' || e.ctrlKey || e.altKey || e.metaKey) return false
    const all = [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((x) => x.tabIndex >= 0 && x.getClientRects().length)
    if (!all.length) return true
    const at = all.indexOf(document.activeElement as HTMLElement)
    const next = e.shiftKey ? (at <= 0 ? all.length - 1 : at - 1) : (at + 1) % all.length
    if (at >= 0 && next === at + (e.shiftKey ? -1 : 1)) return false
    all[next].focus()
    return true
  })
}

export function popup(el: HTMLElement) {
  givesFocusBack()
  keepsTab(el, 'menu')
  if (!typing(document.activeElement)) queueMicrotask(() => el.focus({ preventScroll: true }))
}

export function modal(el: HTMLElement) {
  givesFocusBack()
  keepsTab(el)
}
