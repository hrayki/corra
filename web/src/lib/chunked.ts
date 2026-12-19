import { createSignal, onCleanup } from 'solid-js'

export function createChunkedList(initial: number, step: number) {
  const [count, setCount] = createSignal(initial)
  const seen = new Set<Element>()
  let current: Element | undefined
  function grow() {
    setCount((c) => c + step)
  }
  function ensure(index: number) {
    if (index >= count()) setCount(index + 1)
  }
  function reset() {
    setCount(initial)
  }
  function shown<T>(list: T[]): T[] {
    return list.slice(0, count())
  }
  const observer = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!seen.has(entry.target)) {
          seen.add(entry.target)
          continue
        }
        if (entry.isIntersecting) grow()
      }
    },
    { rootMargin: '0px 0px 200px 0px' },
  )
  function sentinel(el: HTMLDivElement | undefined) {
    if (current && current !== el) {
      observer.unobserve(current)
      seen.delete(current)
    }
    current = el
    if (el) observer.observe(el)
  }
  function onFocusIn(e: FocusEvent) {
    const el = e.target instanceof Element ? e.target.closest('[data-chunk-tail]') : null
    if (el) grow()
  }
  onCleanup(() => observer.disconnect())
  return { count, grow, ensure, reset, shown, sentinel, onFocusIn }
}
