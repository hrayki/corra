export type VirtualSpan = { key: string; top: number; size: number }

export function scrollFor(span: VirtualSpan, scrollTop: number, viewport: number): number {
  if (span.top < scrollTop) return span.top
  const bottom = span.top + span.size
  if (bottom > scrollTop + viewport) return span.size > viewport ? span.top : bottom - viewport
  return scrollTop
}

export function clampScroll(top: number, total: number, viewport: number): number {
  return Math.max(0, Math.min(top, Math.max(0, total - viewport)))
}
