import { For, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from 'solid-js'
import { rangeOf, stackSpans, totalOf } from '../lib/virtual'

function Slot(props: {
  vkey: string
  top: number
  observe: (key: string, el: HTMLElement) => void
  release: (key: string, el: HTMLElement) => void
  render: () => JSX.Element
}) {
  let el!: HTMLDivElement
  onMount(() => props.observe(props.vkey, el))
  onCleanup(() => props.release(props.vkey, el))
  return (
    <div data-vkey={props.vkey} ref={el} class="absolute inset-x-0 top-0" style={{ top: `${props.top}px` }}>
      {props.render()}
    </div>
  )
}

export function VirtualList(props: {
  keys: string[]
  height: (key: string, index: number) => number
  overscan?: number
  class?: string
  render: (key: string) => JSX.Element
}) {
  let scroller: HTMLDivElement | undefined
  let itemObserver: ResizeObserver | undefined
  let boxObserver: ResizeObserver | undefined
  const observed = new Map<Element, string>()
  const [sizes, setSizes] = createSignal<Record<string, number>>({})
  const [view, setView] = createSignal({ top: 0, height: 0 })
  let lastWidth = -1

  const sync = () => {
    if (!scroller) return
    const top = scroller.scrollTop
    const height = scroller.clientHeight
    const cur = view()
    if (cur.top !== top || cur.height !== height) setView({ top, height })
  }

  const spans = createMemo(() => {
    const measured = sizes()
    return stackSpans(props.keys, (key, index) => measured[key] ?? props.height(key, index))
  })
  const total = createMemo(() => totalOf(spans()))
  const visibleKeys = createMemo(() => {
    const v = view()
    const list = spans()
    const [start, end] = rangeOf(list, v.top, v.height || 800, props.overscan ?? 300)
    return list.slice(start, end).map((span) => span.key)
  })
  const tops = createMemo(() => new Map(spans().map((span) => [span.key, span.top])))

  const observe = (key: string, el: HTMLElement) => {
    observed.set(el, key)
    itemObserver?.observe(el)
  }
  const release = (_key: string, el: HTMLElement) => {
    observed.delete(el)
    itemObserver?.unobserve(el)
  }

  onMount(() => {
    if (!scroller) return
    itemObserver = new ResizeObserver((entries) => {
      const cur = sizes()
      const before = spans()
      const byKey = new Map(before.map((span) => [span.key, span]))
      const wasAtBottom = !!scroller && scroller.scrollTop + scroller.clientHeight >= total() - 1
      let shift = 0
      let next: Record<string, number> | undefined
      for (const entry of entries) {
        const key = observed.get(entry.target)
        if (!key) continue
        const box = entry.borderBoxSize?.[0]
        const height = box ? box.blockSize : (entry.target as HTMLElement).getBoundingClientRect().height
        if (!(height > 0)) continue
        if (cur[key] === undefined || Math.abs(cur[key] - height) > 0.05) {
          next ??= { ...cur }
          next[key] = height
          const old = byKey.get(key)
          if (scroller && old && old.top + old.size <= scroller.scrollTop) shift += height - old.size
        }
      }
      if (!next) return
      setSizes(next)
      if (!scroller) return
      if (wasAtBottom)
        queueMicrotask(() => {
          if (!scroller) return
          scroller.scrollTop = scroller.scrollHeight
          sync()
        })
      else if (Math.abs(shift) > 0.05) {
        scroller.scrollTop += shift
        sync()
      }
    })
    boxObserver = new ResizeObserver(() => {
      if (!scroller) return
      if (scroller.clientWidth !== lastWidth) {
        lastWidth = scroller.clientWidth
        setSizes({})
      }
      sync()
    })
    lastWidth = scroller.clientWidth
    boxObserver.observe(scroller)
    for (const el of observed.keys()) itemObserver.observe(el)
    sync()
  })
  onCleanup(() => {
    itemObserver?.disconnect()
    boxObserver?.disconnect()
  })

  createEffect(() => {
    void props.keys.length
    void total()
    if (scroller) queueMicrotask(sync)
  })

  return (
    <div ref={scroller} class={props.class ?? 'relative'} onScroll={sync}>
      <div class="relative" style={{ height: `${total()}px` }}>
        <For each={visibleKeys()}>
          {(key) => <Slot vkey={key} top={tops().get(key) ?? 0} observe={observe} release={release} render={() => props.render(key)} />}
        </For>
      </div>
    </div>
  )
}
