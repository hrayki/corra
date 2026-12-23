import { onMount } from 'solid-js'

const MIDDLE = 100_000

export function Gutter(props: { side: 'left' | 'right'; onScroll: (by: number) => void }) {
  let el!: HTMLDivElement
  let at = 0
  const rest = () => {
    el.scrollTop = MIDDLE
    at = el.scrollTop
  }
  onMount(rest)
  return (
    <div
      ref={(gutter) => {
        el = gutter
        gutter.addEventListener('scrollend', rest)
      }}
      data-gutter={props.side}
      aria-hidden="true"
      tabindex={-1}
      class="absolute inset-y-0 w-[max(1.5rem,calc((100%-48rem)/2))] overflow-y-scroll overscroll-contain [scrollbar-width:none] max-md:hidden"
      classList={{ 'left-0': props.side === 'left', 'right-0': props.side === 'right' }}
      onPointerEnter={rest}
      onScroll={() => {
        const by = el.scrollTop - at
        at = el.scrollTop
        if (by) props.onScroll(by)
      }}
    >
      <div style={{ height: `${MIDDLE * 2}px` }} />
    </div>
  )
}
