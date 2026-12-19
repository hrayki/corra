export type VirtualSpan = { key: string; top: number; size: number }

export function stackSpans(keys: readonly string[], sizeOf: (key: string, index: number) => number): VirtualSpan[] {
  const out: VirtualSpan[] = []
  let top = 0
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i]
    const size = Math.max(0, sizeOf(key, i))
    out.push({ key, top, size })
    top += size
  }
  return out
}

export function totalOf(spans: readonly VirtualSpan[]): number {
  const last = spans[spans.length - 1]
  return last ? last.top + last.size : 0
}

export function rangeOf(spans: readonly VirtualSpan[], scrollTop: number, viewport: number, overscan: number): [number, number] {
  if (!spans.length) return [0, 0]
  const from = scrollTop - overscan
  const to = scrollTop + viewport + overscan
  let start = 0
  while (start < spans.length && spans[start].top + spans[start].size <= from) start++
  let end = start
  while (end < spans.length && spans[end].top < to) end++
  return [start, Math.max(start, end)]
}

export function scrollFor(span: VirtualSpan, scrollTop: number, viewport: number): number {
  if (span.top < scrollTop) return span.top
  const bottom = span.top + span.size
  if (bottom > scrollTop + viewport) return span.size > viewport ? span.top : bottom - viewport
  return scrollTop
}

export function clampScroll(top: number, total: number, viewport: number): number {
  return Math.max(0, Math.min(top, Math.max(0, total - viewport)))
}
