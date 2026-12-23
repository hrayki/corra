import type { JSX } from 'solid-js'

const EDGE = 8
const GAP = 6
const ENOUGH = 320

export function endOf(anchor: DOMRect, most: number): JSX.CSSProperties {
  const width = Math.min(most, window.innerWidth - EDGE * 2)
  const above = anchor.top - GAP - EDGE
  const below = window.innerHeight - anchor.bottom - GAP - EDGE
  const up = below < ENOUGH && above > below
  return {
    position: 'fixed',
    left: `${Math.max(EDGE, Math.min(anchor.right - width, window.innerWidth - width - EDGE))}px`,
    width: `${width}px`,
    'max-height': `min(80vh, ${up ? above : below}px)`,
    ...(up ? { bottom: `${window.innerHeight - anchor.top + GAP}px` } : { top: `${anchor.bottom + GAP}px` }),
  }
}
