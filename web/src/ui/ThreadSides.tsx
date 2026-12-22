import { Show, createEffect, createMemo, createResource, createSignal, mapArray, on, onCleanup, onMount } from 'solid-js'
import { errorText } from '../lib/action'
import { besideChat, panel } from '../lib/panel'
import { ensureEvent, allSaid } from '../lib/feed'
import { saidIn, withEarlier, type Message } from '../lib/said'
import { hubConnected, state } from '../lib/state'
import type { ThreadFacts } from '../lib/threadFacts'
import { PanelToggle, PopOut } from './PanelToggle'
import { createPeek } from './peek'
import { SmallCard, ThreadCard } from './ThreadCard'
import { MessageList, MessageTicks } from './YourMessages'

const WIDE = '[data-ui="agent-message"] :is(table, .codewrap)'
const NEAR = 10
const READING = 0.4
const HANDS = ['wheel', 'touchmove', 'pointerdown', 'keydown'] as const

const keyOf = (el: Element) => (el instanceof HTMLElement && el.dataset.find) || el.querySelector<HTMLElement>('[data-find]')?.dataset.find

export function ThreadSides(props: {
  thread: string
  facts: ThreadFacts
  scroller: () => HTMLElement | undefined
  onFind: () => void
  onError: (message: string) => void
  onJump: () => void
}) {
  const room = besideChat
  const [covered, setCovered] = createSignal({ left: false, right: false })
  const [now, setNow] = createSignal<string>()
  const turns = mapArray(
    () => state.views[props.thread]?.turns ?? [],
    (t) => createMemo(() => saidIn(t)),
  )
  const loaded = createMemo(() => turns().flatMap((t) => t()))
  const [all] = createResource(
    () => (hubConnected() && state.views[props.thread] && state.earlier[props.thread] != null ? props.thread : undefined),
    (thread) => allSaid(thread).catch(() => []),
  )
  const said = createMemo(() => withEarlier(all.latest ?? [], loaded()))
  const [going, setGoing] = createSignal<string>()
  const peek = createPeek()
  let left: HTMLDivElement | undefined
  let right!: HTMLDivElement
  let frame = 0
  let picked: string | undefined

  const reading = (scroller: HTMLElement) => {
    const known = new Set(loaded().map((m) => m.item))
    const box = scroller.getBoundingClientRect()
    const above = scroller.scrollTop
    const below = scroller.scrollHeight - above - scroller.clientHeight
    const line = box.top + Math.max(Math.min(box.height * READING, above), box.height - below)
    let shown: string | undefined
    for (const el of scroller.querySelectorAll('[data-ui="user-message"]')) {
      const key = keyOf(el)
      if (!key || !known.has(key)) continue
      const r = el.getBoundingClientRect()
      if (key === picked && r.bottom > box.top && r.top < box.bottom) return key
      if (!shown || r.top <= line) shown = key
    }
    return shown
  }
  const look = () => {
    frame = 0
    const scroller = props.scroller()
    if (!scroller) return
    const wide = [...scroller.querySelectorAll(WIDE)].map((el) => el.getBoundingClientRect())
    const under = (el: HTMLElement | undefined) => {
      if (!el) return false
      const side = el.getBoundingClientRect()
      return wide.some(
        (r) => r.right > side.left - NEAR && r.left < side.right + NEAR && r.bottom > side.top - NEAR && r.top < side.bottom + NEAR,
      )
    }
    const next = { left: under(left), right: under(right) }
    if (next.left !== covered().left || next.right !== covered().right) setCovered(next)
    setNow(reading(scroller))
  }
  const soon = () => (frame ||= requestAnimationFrame(look))
  const byHand = (e: Event) => {
    picked = undefined
    if (e.type !== 'pointerdown') soon()
  }
  onMount(() => {
    const scroller = props.scroller()
    if (!scroller) return
    const ro = new ResizeObserver(soon)
    for (const el of [right, scroller, ...scroller.children]) ro.observe(el)
    scroller.addEventListener('scroll', soon, { passive: true })
    for (const e of HANDS) scroller.addEventListener(e, byHand, { passive: true })
    onCleanup(() => {
      ro.disconnect()
      scroller.removeEventListener('scroll', soon)
      for (const e of HANDS) scroller.removeEventListener(e, byHand)
      cancelAnimationFrame(frame)
    })
  })
  createEffect(on([() => room().width, said], soon))

  const bubble = (item: string) =>
    props
      .scroller()
      ?.querySelector(`[data-find="${CSS.escape(item)}"]`)
      ?.closest('[data-ui="user-message"]')
  const frameDone = () => new Promise<void>((done) => requestAnimationFrame(() => done()))
  const jump = async (m: Message) => {
    picked = m.item
    props.onJump()
    if (!bubble(m.item) && m.seq !== undefined) {
      setGoing(m.item)
      await ensureEvent(props.thread, m.seq).catch((e: unknown) => props.onError(errorText(e)))
      setGoing(undefined)
      await frameDone()
    }
    for (let i = 0, steady = 0; i < 12 && steady < 2 && picked === m.item; i++) {
      const scroller = props.scroller()
      const el = bubble(m.item)
      if (!scroller || !el) break
      const top = scroller.scrollTop
      scroller.scrollTop += Math.round(el.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 28)
      steady = scroller.scrollTop === top ? steady + 1 : 0
      await frameDone()
    }
    soon()
  }
  const onWheel = (e: WheelEvent) => {
    const scroller = props.scroller()
    if (!scroller || e.ctrlKey) return
    for (let el = e.target instanceof Element ? e.target : null; el && el !== e.currentTarget; el = el.parentElement)
      if (el.scrollHeight > el.clientHeight + 1 && getComputedStyle(el).overflowY === 'auto') return
    scroller.dispatchEvent(new WheelEvent('wheel'))
    scroller.scrollBy({ top: e.deltaMode === WheelEvent.DOM_DELTA_LINE ? e.deltaY * 16 : e.deltaY, behavior: 'instant' })
  }
  const side = 'absolute z-10 transition-[opacity,visibility] duration-150'
  const away = 'invisible opacity-0'
  return (
    <>
      <Show when={said().length > 1}>
        <div class="pointer-events-none absolute top-3 bottom-12 left-4 z-10" style={{ width: `${room().width}px` }}>
          <div
            ref={(el) => {
              left = el
              soon()
            }}
            class="pointer-events-auto flex max-h-full flex-col transition-[opacity,visibility] duration-150"
            classList={{ [away]: covered().left && !peek.open(), 'w-fit': room().sides === 'small' }}
            onWheel={onWheel}
          >
            <Show
              when={room().sides === 'full'}
              fallback={<MessageTicks said={said()} now={now()} going={going()} onPick={(m) => void jump(m)} peek={peek} />}
            >
              <MessageList said={said()} now={now()} going={going()} onPick={(m) => void jump(m)} />
            </Show>
          </div>
        </div>
      </Show>
      <div
        ref={right}
        class={`${side} top-2.5 right-3`}
        classList={{ [away]: covered().right }}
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
