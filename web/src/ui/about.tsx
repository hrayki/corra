import { Show, createEffect, createSignal, createUniqueId, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import Info from '~glyph/info'
import { closes } from '../lib/nav'

const REST_MS = 120
const LEAVE_MS = 140
const WIDTH = 320
const GAP = 6
const EDGE = 12

export function About(props: { name: string; class?: string; children: JSX.Element }) {
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  let btn!: HTMLButtonElement
  let icon!: HTMLSpanElement
  let tip: HTMLDivElement | undefined
  let timer: number | undefined
  let pinned = false
  const after = (ms: number, act: () => void) => {
    clearTimeout(timer)
    timer = window.setTimeout(act, ms)
  }
  const close = () => {
    clearTimeout(timer)
    pinned = false
    setOpen(false)
  }
  const move = (e: PointerEvent) => {
    if (e.pointerType !== 'mouse' || e.buttons) return
    if (open()) clearTimeout(timer)
    else if (e.movementX || e.movementY) after(REST_MS, () => setOpen(true))
  }
  const leave = (e: PointerEvent) => {
    if (e.pointerType === 'mouse' && !pinned) after(LEAVE_MS, close)
  }
  const press = () => {
    if (open() && pinned) return close()
    clearTimeout(timer)
    pinned = true
    setOpen(true)
  }
  const place = (el: HTMLDivElement) => {
    const at = icon.getBoundingClientRect()
    const width = Math.min(WIDTH, window.innerWidth - 2 * EDGE)
    el.style.maxWidth = `${width}px`
    el.style.left = `${Math.max(EDGE, Math.min(at.left - EDGE, window.innerWidth - el.offsetWidth - EDGE))}px`
    const below = at.bottom + GAP
    const fits = below + el.offsetHeight + EDGE <= window.innerHeight
    el.style.top = `${fits ? below : Math.max(EDGE, at.top - GAP - el.offsetHeight)}px`
  }
  closes(open, close)
  onCleanup(() => clearTimeout(timer))
  createEffect(() => {
    if (!open()) return
    place(tip!)
    const outside = (e: PointerEvent) => {
      const at = e.target as Node
      if (!btn.contains(at) && !tip?.contains(at)) close()
    }
    document.addEventListener('pointerdown', outside, true)
    window.addEventListener('scroll', close, true)
    const onResize = () => place(tip!)
    window.addEventListener('resize', onResize)
    onCleanup(() => {
      document.removeEventListener('pointerdown', outside, true)
      window.removeEventListener('scroll', close, true)
      window.removeEventListener('resize', onResize)
    })
  })
  return (
    <>
      <button
        data-ui="button"
        ref={btn}
        type="button"
        class={`group inline-flex items-center gap-1.5 text-left ${props.class ?? ''}`}
        aria-describedby={open() ? id : undefined}
        onPointerMove={move}
        onPointerLeave={leave}
        onFocus={() => btn.matches(':focus-visible') && setOpen(true)}
        onBlur={close}
        onClick={press}
      >
        {props.name}
        <span ref={icon} class="shrink-0 transition-colors" classList={{ 'text-ink': open(), 'text-faint group-hover:text-ink': !open() }}>
          <Info size={13} />
        </span>
      </button>
      <Show when={open()}>
        <Portal>
          <div
            ref={tip}
            id={id}
            role="tooltip"
            class="fixed z-50 w-max rounded-lg border border-line bg-[var(--solid)] px-3 py-2 text-[12.5px] leading-[1.55] text-ink shadow-[var(--shadow)]"
            onPointerEnter={() => clearTimeout(timer)}
            onPointerLeave={leave}
          >
            {props.children}
          </div>
        </Portal>
      </Show>
    </>
  )
}
