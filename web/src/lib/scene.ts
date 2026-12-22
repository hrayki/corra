export type Box = [x: number, y: number, width: number, height: number]
export type Happening = 'sent' | 'reply' | 'step' | 'done' | 'failed' | 'waiting'

export const frames = new Set<HTMLIFrameElement>()

export function tell(message: Record<string, unknown>) {
  for (const f of frames) f.contentWindow?.postMessage(message, '*')
}

export const boxOf = (el: Element | null | undefined): Box | undefined => {
  const r = el?.getBoundingClientRect()
  return r && r.width > 0 ? [r.x, r.y, r.width, r.height] : undefined
}

export function happened(name: Happening, el?: Element) {
  if (frames.size) requestAnimationFrame(() => tell({ type: 'event', name, box: boxOf(el) }))
}
