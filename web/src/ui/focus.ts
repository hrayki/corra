import { onCleanup } from 'solid-js'
import { route } from '../lib/nav'

let owed: Element | null = null

export function givesFocusBack() {
  const before = owed ?? document.activeElement
  owed = null
  const from = route()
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
