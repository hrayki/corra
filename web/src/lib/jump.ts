import { createSignal } from 'solid-js'
import { desktop } from './desktop'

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
    const n = /^Digit([1-9])$/.exec(e.code)
    if (n && e.ctrlKey && (e.shiftKey || !jumpNeedsShift())) {
      e.preventDefault()
      e.stopPropagation()
      const id = order()[Number(n[1]) - 1]
      if (id) go(id)
      return
    }
    hide()
  }
  const up = (e: KeyboardEvent) => {
    if (e.key === 'Control') hide()
    else if (e.key === 'Shift' && hints() === 'ctrl-shift') setHints('ctrl')
  }
  window.addEventListener('keydown', down, true)
  window.addEventListener('keyup', up, true)
  window.addEventListener('blur', hide)
  document.addEventListener('visibilitychange', hide)
  return () => {
    hide()
    window.removeEventListener('keydown', down, true)
    window.removeEventListener('keyup', up, true)
    window.removeEventListener('blur', hide)
    document.removeEventListener('visibilitychange', hide)
  }
}
