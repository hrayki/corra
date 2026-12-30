import { createSignal, getOwner, onCleanup, runWithOwner, type Signal } from 'solid-js'
import type { TurnView } from '../lib/timeline'

const NEAR = '150% 0px'
const FEW = 20
const DRAWN_AROUND = 2

const asks = (t: TurnView) => [...t.entries, ...t.after].some((e) => e.type === 'request' && !e.request.response)

const holdsAnchor = (t: TurnView, anchor: string) =>
  t.id === anchor || `${t.id}:input` === anchor || t.entries.some((e) => e.type === 'item' && e.item.id === anchor)

export function drawnAtFirst(turns: readonly TurnView[], anchor?: string): readonly TurnView[] {
  if (turns.length <= FEW) return turns
  const at = anchor === undefined ? -1 : turns.findIndex((t) => holdsAnchor(t, anchor))
  return at < 0 ? turns.slice(-FEW) : turns.slice(Math.max(0, at - DRAWN_AROUND), at + DRAWN_AROUND + 1)
}

export function heldPlace(scroller: HTMLElement): () => boolean {
  const { top, bottom } = scroller.getBoundingClientRect()
  let kept: HTMLElement | undefined
  for (const turn of scroller.querySelectorAll<HTMLElement>('[data-turn]')) {
    const r = turn.getBoundingClientRect()
    if (r.bottom <= top || !r.height) continue
    if (r.top >= bottom) break
    kept ??= turn
    if (turn.dataset.resting === undefined) {
      kept = turn
      break
    }
  }
  if (!kept) return () => false
  const id = CSS.escape(kept.dataset.turn!)
  const was = kept.getBoundingClientRect().top
  return () => {
    const now = scroller.querySelector(`[data-turn="${id}"]`)
    const by = now ? now.getBoundingClientRect().top - was : 0
    if (Math.abs(by) < 0.5) return false
    scroller.scrollTop += by
    return true
  }
}

export function createResting(scroller: () => HTMLElement | undefined, keepPlace: (change: () => void) => void) {
  const owner = getOwner()
  const rests = new Map<string, Signal<boolean>>()
  const boxes = new Map<string, HTMLElement>()
  const wanted = new Set<string>()
  let frame = 0
  let watcher: IntersectionObserver | undefined

  const watch = () =>
    (watcher ??= new IntersectionObserver(
      (seen) => {
        for (const { target, isIntersecting } of seen) {
          const id = (target as HTMLElement).dataset.turn!
          if (isIntersecting && boxes.has(id)) wanted.add(id)
          else wanted.delete(id)
        }
        drawSoon()
      },
      { root: scroller(), rootMargin: NEAR },
    ))

  const nearest = () => {
    const view = scroller()!.getBoundingClientRect()
    const middle = view.top + view.height / 2
    let best: string | undefined
    let least = Infinity
    for (const id of wanted) {
      const r = boxes.get(id)!.getBoundingClientRect()
      const far = r.top > middle ? r.top - middle : Math.max(0, middle - r.bottom)
      if (far < least) [best, least] = [id, far]
    }
    return best
  }

  const drawSoon = () => {
    if (!wanted.size || frame) return
    frame = requestAnimationFrame(() => {
      frame = 0
      const id = nearest()
      if (id !== undefined) keepPlace(() => draw(id))
      drawSoon()
    })
  }

  const draw = (id: string) => {
    wanted.delete(id)
    rests.get(id)?.[1](false)
  }

  onCleanup(() => {
    cancelAnimationFrame(frame)
    watcher?.disconnect()
  })

  return {
    rest(t: TurnView): () => boolean {
      if (!t.outcome || asks(t)) return () => false
      const [resting, setResting] = runWithOwner(owner, () => createSignal(true))!
      rests.set(t.id, [resting, setResting])
      return resting
    },
    box(id: string, el: HTMLElement) {
      boxes.set(id, el)
      queueMicrotask(() => boxes.get(id) === el && watch().observe(el))
      onCleanup(() => {
        watcher?.unobserve(el)
        wanted.delete(id)
        if (boxes.get(id) === el) boxes.delete(id)
      })
    },
    draw,
  }
}
