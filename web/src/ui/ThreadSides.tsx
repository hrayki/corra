import { Show, createEffect, createMemo, createResource, createSignal, mapArray, on, onCleanup, onMount } from 'solid-js'
import { errorText } from '../lib/action'
import { besideChat } from '../lib/panel'
import { ensureEvent, allSaid } from '../lib/feed'
import { saidIn, withEarlier, type Message } from '../lib/said'
import { hubConnected, state } from '../lib/state'
import type { ThreadFacts } from '../lib/threadFacts'
import { createPeek } from './peek'
import { SmallCard, ThreadCard, fits } from './ThreadCard'
import { MessageList, MessageTicks } from './YourMessages'

const WIDE = '[data-ui="agent-message"] :is(table, .codewrap)'
const NEAR = 10
const READING = 0.4
const RIGHT = 12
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
  const [bar, setBar] = createSignal(0)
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
    if (e.target instanceof Node && left?.contains(e.target)) return
    picked = undefined
    if (e.type !== 'pointerdown') soon()
  }
  onMount(() => {
    const scroller = props.scroller()
    if (!scroller) return
    const ro = new ResizeObserver(() => {
      setBar(scroller.offsetWidth - scroller.clientWidth)
      soon()
    })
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
  const fades = 'pointer-events-auto transition-[opacity,visibility] duration-150'
  const away = 'invisible opacity-0'
  return (
    <div class="sticky top-0 z-10 h-0">
      <div class="pointer-events-none absolute inset-x-0 top-0 h-[100cqh] overflow-clip">
        <Show when={said().length > 1}>
          <div class="absolute top-3 bottom-12 left-4" style={{ width: `${room().width}px` }}>
            <div
              ref={(el) => {
                left = el
                soon()
              }}
              class={`${fades} flex max-h-full flex-col`}
              classList={{ [away]: covered().left && !peek.open(), 'w-fit': room().sides === 'small' }}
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
          class={`${fades} absolute top-2.5`}
          classList={{ [away]: covered().right }}
          style={{ width: `${room().width}px`, right: `${Math.max(0, RIGHT - bar())}px` }}
        >
          <Show when={room().sides === 'full'} fallback={<SmallCard facts={props.facts} onFind={props.onFind} onError={props.onError} />}>
            <ThreadCard facts={props.facts} onFind={props.onFind} onError={props.onError} class={fits} />
          </Show>
        </div>
      </div>
    </div>
  )
}
