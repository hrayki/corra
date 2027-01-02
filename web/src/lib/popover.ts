import type { JSX } from 'solid-js'
import type { Box } from './spot'

export const EDGE = 8
export const GAP = 6
const ENOUGH = 320

const within = (at: number, size: number, room: number) => Math.max(EDGE, Math.min(at, room - size - EDGE))

export function hung(at: Box, most: number, align: 'start' | 'end'): JSX.CSSProperties {
  const width = Math.min(most, window.innerWidth - EDGE * 2)
  const above = at.y - GAP - EDGE
  const below = window.innerHeight - at.y - at.h - GAP - EDGE
  const up = below < ENOUGH && above > below
  return {
    position: 'fixed',
    left: `${within(align === 'start' ? at.x : at.x + at.w - width, width, window.innerWidth)}px`,
    width: `${width}px`,
    'max-height': `min(80vh, ${up ? above : below}px)`,
    ...(up ? { bottom: `${window.innerHeight - at.y + GAP}px` } : { top: `${at.y + at.h + GAP}px` }),
  }
}

export function beside(at: Box, { w, h }: { w: number; h: number }) {
  const below = at.y + at.h + GAP
  const fits = below + h + EDGE <= window.innerHeight
  return { left: within(at.x, w, window.innerWidth), top: within(fits ? below : at.y - GAP - h, h, window.innerHeight) }
}

export function atPointer(x: number, y: number, { w, h }: { w: number; h: number }) {
  const side = (at: number, size: number, room: number) => within(at + size + EDGE > room ? at - size : at, size, room)
  return { left: side(x, w, window.innerWidth), top: side(y, h, window.innerHeight) }
}
