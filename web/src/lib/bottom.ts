import { createSignal, onCleanup } from 'solid-js'

const bars = new Set<HTMLElement>()
const [changed, setChanged] = createSignal(0)
const again = () => setChanged((n) => n + 1)
const sizes = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(again)
if (typeof window !== 'undefined') window.addEventListener('resize', again)

export function atBottom(el: HTMLElement) {
  bars.add(el)
  sizes?.observe(el)
  onCleanup(() => {
    bars.delete(el)
    sizes?.unobserve(el)
    again()
  })
}

export function clearOfBars(left: number, right: number): number {
  changed()
  const tops = [...bars].map((el) => el.getBoundingClientRect()).filter((r) => r.height > 0 && r.left < right && r.right > left)
  return Math.max(0, ...tops.map((r) => window.innerHeight - r.top))
}
