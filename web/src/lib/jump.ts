import { createSignal } from 'solid-js'
import { desktop } from './bridge'
import { bind, watchKeys } from './keymap'

const CTRL_ALONE_MS = 300

const [hints, setHints] = createSignal<'ctrl' | 'ctrl-shift' | null>(null)
export { hints }

export const jumpNeedsShift = () => !desktop()

let timer: ReturnType<typeof setTimeout> | undefined

function hide() {
  clearTimeout(timer)
  timer = undefined
  setHints(null)
}

const ctrlHeld = (e: KeyboardEvent | PointerEvent) => e.ctrlKey || e.getModifierState('Control')

const hideUnlessCtrl = (e: PointerEvent) => {
  if ((hints() || timer) && !ctrlHeld(e)) hide()
}

const jumpTo = (e: KeyboardEvent) => {
  const n = /^Digit([1-9])$/.exec(e.code)
  return n && e.ctrlKey && !e.altKey && !e.metaKey && (e.shiftKey || !jumpNeedsShift()) ? Number(n[1]) : null
}

export function jumpKeys(order: () => string[], go: (id: string) => void) {
  const down = (e: KeyboardEvent) => {
    if (e.altKey || e.metaKey) return hide()
    if (e.key === 'Control' || (e.key === 'Shift' && e.ctrlKey)) {
      if ((e.shiftKey || e.key === 'Shift') && jumpNeedsShift()) {
        clearTimeout(timer)
        setHints('ctrl-shift')
      } else if (!hints() && !timer) {
        timer = setTimeout(() => {
          timer = undefined
          setHints('ctrl')
        }, CTRL_ALONE_MS)
      }
      return
    }
    if (!jumpTo(e)) hide()
  }
  const unbind = bind('global', (e) => {
    const n = jumpTo(e)
    if (!n) return false
    const id = order()[n - 1]
    if (id) go(id)
    return true
  })
  const up = (e: KeyboardEvent) => {
    if (e.key === 'Control' || !ctrlHeld(e)) hide()
    else if (e.key === 'Shift' && hints() === 'ctrl-shift') setHints('ctrl')
  }
  const unwatch = watchKeys(down)
  window.addEventListener('keyup', up, true)
  window.addEventListener('pointermove', hideUnlessCtrl, true)
  window.addEventListener('pointerdown', hideUnlessCtrl, true)
  window.addEventListener('focusin', hide, true)
  window.addEventListener('focus', hide)
  window.addEventListener('blur', hide)
  document.addEventListener('visibilitychange', hide)
  return () => {
    hide()
    unwatch()
    unbind()
    window.removeEventListener('keyup', up, true)
    window.removeEventListener('pointermove', hideUnlessCtrl, true)
    window.removeEventListener('pointerdown', hideUnlessCtrl, true)
    window.removeEventListener('focusin', hide, true)
    window.removeEventListener('focus', hide)
    window.removeEventListener('blur', hide)
    document.removeEventListener('visibilitychange', hide)
  }
}
