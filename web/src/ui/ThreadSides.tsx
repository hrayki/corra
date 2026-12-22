import { Show, createEffect, createSignal, on, onCleanup, onMount } from 'solid-js'
import { besideChat, panel } from '../lib/panel'
import type { ThreadFacts } from '../lib/threadFacts'
import { PanelToggle, PopOut } from './PanelToggle'
import { SmallCard, ThreadCard } from './ThreadCard'

const WIDE = '[data-ui="agent-message"] :is(table, .codewrap)'
const NEAR = 10

export function ThreadSides(props: {
  facts: ThreadFacts
  scroller: () => HTMLElement | undefined
  onFind: () => void
  onError: (message: string) => void
}) {
  const room = besideChat
  const [covered, setCovered] = createSignal(false)
  let right!: HTMLDivElement
  let frame = 0
  const look = () => {
    frame = 0
    const scroller = props.scroller()
    if (!scroller || !right) return
    const side = right.getBoundingClientRect()
    setCovered(
      [...scroller.querySelectorAll(WIDE)].some((el) => {
        const r = el.getBoundingClientRect()
        return r.right > side.left - NEAR && r.bottom > side.top - NEAR && r.top < side.bottom + NEAR
      }),
    )
  }
  const soon = () => (frame ||= requestAnimationFrame(look))
  onMount(() => {
    const scroller = props.scroller()
    if (!scroller) return
    const ro = new ResizeObserver(soon)
    for (const el of [right, scroller, ...scroller.children]) ro.observe(el)
    scroller.addEventListener('scroll', soon, { passive: true })
    onCleanup(() => {
      ro.disconnect()
      scroller.removeEventListener('scroll', soon)
      cancelAnimationFrame(frame)
    })
  })
  createEffect(on(() => room().width, soon))
  const onWheel = (e: WheelEvent) => {
    const scroller = props.scroller()
    if (!scroller || e.ctrlKey) return
    scroller.dispatchEvent(new WheelEvent('wheel'))
    scroller.scrollBy({ top: e.deltaMode === WheelEvent.DOM_DELTA_LINE ? e.deltaY * 16 : e.deltaY, behavior: 'instant' })
  }
  return (
    <>
      <div
        ref={right}
        class="absolute top-2.5 right-3 z-10 transition-[opacity,visibility] duration-150"
        classList={{ 'invisible opacity-0': covered() }}
        style={{ width: `${room().width}px` }}
        onWheel={onWheel}
      >
        <Show when={room().sides === 'full'} fallback={<SmallCard facts={props.facts} onFind={props.onFind} onError={props.onError} />}>
          <ThreadCard facts={props.facts} onFind={props.onFind} onError={props.onError} />
        </Show>
      </div>
      <Show when={!panel()}>
        <div class="absolute top-[9.5px] right-3 z-20 flex">
          <Show when={room().sides === 'full'}>
            <PopOut thread={props.facts.thread()!.id} />
          </Show>
          <PanelToggle />
        </div>
      </Show>
    </>
  )
}
