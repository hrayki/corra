import { Show, createEffect, createResource, createSignal, on, onCleanup, onMount, type JSX } from 'solid-js'
import Maximize2 from '~glyph/arrows-out-simple'
import X from 'lucide-solid/icons/x'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'
import { heightOf, keepHeight } from '../lib/shown'
import { mode } from '../lib/theme'
import { Btn } from './controls'
import { modal } from './modal'

const typing = (el: EventTarget | null) => {
  return el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement || (el instanceof HTMLElement && el.isContentEditable)
}

export type FrameHold = {
  say: (message: object) => void
  full: () => boolean
  setFull: (on: boolean) => void
  tall: (height: number) => void
  width: () => number
  used: () => boolean
  drawn: () => boolean
  seen: () => boolean
}

export function PageFrame(props: {
  src: string
  title: string
  from?: string
  known: string
  load: () => Promise<string>
  rules?: () => { policy: string; frames: string[] }
  allow?: string
  bare?: boolean
  waiting?: JSX.Element
  problem?: string
  onAgain?: () => void
  strip?: JSX.Element
  hold?: (hold: FrameHold) => void
  hear?: (said: unknown) => void
}) {
  let box: HTMLDivElement | undefined
  let frame: HTMLIFrameElement | undefined
  let closeBtn: HTMLButtonElement | undefined
  const [height, setHeight] = createSignal(heightOf(props.known))
  const [told, setTold] = createSignal(false)
  const [drawn, setDrawn] = createSignal(false)
  const [seen, setSeen] = createSignal(false)
  const [full, setFull] = createSignal(false)
  const [over, setOver] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [html, { refetch }] = createResource(() => props.load())
  const [ready, setReady] = createSignal(false)
  const [stopped, setStopped] = createSignal(false)
  const problem = () =>
    stopped()
      ? 'Stopped, because it took the keyboard while you were typing.'
      : html.error
        ? errorText(html.error)
        : props.problem || undefined
  const again = () => {
    setReady(false)
    setDrawn(false)
    setTold(false)
    props.onAgain?.()
    if (stopped()) setStopped(false)
    else void refetch()
  }
  const say = (message: object) => frame?.contentWindow?.postMessage(message, '*')

  const heard = (e: MessageEvent) => {
    if (!frame || e.source !== frame.contentWindow) return
    if (e.data?.type === 'ready') return setReady(true)
    if (e.data?.type === 'height') {
      if (e.data.height > 0) setDrawn(true)
      if (!full() && !told()) setHeight(keepHeight(props.known, e.data.height) ?? height())
      return
    }
    if (e.data?.type === 'escape') return setFull(false)
    props.hear?.(e.data)
  }
  let typedIn: HTMLElement | undefined
  const entered = (e: FocusEvent) => {
    typedIn = typing(e.target) ? (e.target as HTMLElement) : undefined
    setBusy(!!typedIn)
  }
  const left = () =>
    requestAnimationFrame(() => {
      if (typing(document.activeElement)) return
      const took = document.activeElement === frame && !over() && !full() && typedIn
      if (took) {
        setStopped(true)
        took.focus()
      } else if (document.hasFocus()) {
        typedIn = undefined
        setBusy(false)
      }
    })
  onMount(() => {
    props.hold?.({
      say,
      full,
      setFull,
      tall: (said) => {
        setTold(true)
        setDrawn(true)
        if (!full()) setHeight(keepHeight(props.known, said) ?? height())
      },
      width: () => frame?.clientWidth ?? 0,
      used: () => document.activeElement === frame,
      drawn,
      seen,
    })
    const looks = new IntersectionObserver((all) => setSeen(!!all.at(-1)?.isIntersecting))
    if (frame) looks.observe(frame)
    onCleanup(() => looks.disconnect())
    addEventListener('message', heard)
    document.addEventListener('focusin', entered)
    document.addEventListener('focusout', left)
    const now = document.activeElement
    if (typing(now)) {
      typedIn = now as HTMLElement
      setBusy(true)
    }
  })
  onCleanup(() => {
    removeEventListener('message', heard)
    document.removeEventListener('focusin', entered)
    document.removeEventListener('focusout', left)
  })

  createEffect(() => {
    const text = html.state === 'ready' ? html() : undefined
    if (ready() && text !== undefined) say({ type: 'page', html: text, mode: mode(), ...props.rules?.() })
  })
  createEffect(on(mode, (m) => say({ type: 'mode', mode: m }), { defer: true }))
  createEffect(() => {
    const el = box
    if (problem() || !el) return
    if (!full()) return el.matches(':popover-open') ? el.hidePopover() : undefined
    el.showPopover()
    modal(el)
    onCleanup(() => el.removeAttribute('aria-modal'))
    closeBtn?.focus({ preventScroll: true })
  })
  closes(full, () => setFull(false), 'dialog')

  const name = () => (
    <>
      {props.title}
      <Show when={props.from}>
        <span class="ml-2 font-normal" classList={{ 'text-mute': full(), 'text-faint': !full() }}>
          {props.from}
        </span>
      </Show>
    </>
  )

  return (
    <div class="my-3">
      <Show
        when={!problem()}
        fallback={
          <div
            class="flex items-center justify-center gap-3 rounded-xl border border-line px-4 text-[13px] text-mute"
            style={{ height: `${height()}px` }}
          >
            {problem()}
            <Btn small onClick={again}>
              {stopped() ? 'Run again' : 'Try again'}
            </Btn>
          </div>
        }
      >
        <div style={{ 'min-height': `${height()}px` }}>
          <div
            ref={box}
            popover={full() ? 'manual' : undefined}
            data-safe=""
            role={full() ? 'dialog' : undefined}
            aria-label={full() ? props.title : undefined}
            onPointerEnter={() => setOver(true)}
            onPointerLeave={() => setOver(false)}
            class="m-0 flex flex-col overflow-hidden p-0 text-ink"
            classList={{
              'fixed inset-0 h-dvh max-h-none w-screen max-w-none border-0 bg-bg': full(),
              'relative w-full': !full(),
              'rounded-xl border border-line bg-bg': !full() && !props.bare,
            }}
          >
            <Show when={full()}>
              <div class="flex h-11 shrink-0 items-center gap-3 border-b border-line pr-1.5 pl-4">
                <span class="min-w-0 flex-1 truncate text-[13.5px] font-medium">{name()}</span>
                <button
                  ref={closeBtn}
                  type="button"
                  data-ui="button"
                  aria-label="Close"
                  title="Close (Esc)"
                  onClick={() => setFull(false)}
                  class="flex size-9 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
                >
                  <X size={17} />
                </button>
              </div>
            </Show>
            <iframe
              ref={frame}
              src={props.src}
              title={props.title}
              sandbox="allow-scripts allow-forms"
              allow={props.allow}
              referrerpolicy="no-referrer"
              inert={busy() && !over() && !full()}
              class="w-full border-0"
              classList={{ 'min-h-0 flex-1': full() }}
              style={{ 'color-scheme': mode(), height: full() ? undefined : `${height()}px` }}
            />
            <Show when={props.waiting && !drawn()}>
              <div class="pointer-events-none absolute inset-0 flex items-center justify-center text-[13px] text-mute">{props.waiting}</div>
            </Show>
            {props.strip}
            <Show when={full()}>
              <span tabindex="0" aria-hidden="true" onFocus={() => closeBtn?.focus()} />
            </Show>
          </div>
        </div>
      </Show>
      <div class="mt-1.5 flex items-center gap-3 text-[12.5px] text-mute">
        <span class="min-w-0 flex-1 truncate" title={props.title}>
          {name()}
        </span>
        <Show when={!problem()}>
          <button
            type="button"
            data-ui="button"
            onClick={() => setFull(true)}
            class="inline-flex shrink-0 items-center gap-1.5 rounded-md px-1.5 py-1 hover:bg-ink/5 hover:text-ink max-md:py-2"
          >
            <Maximize2 size={13} />
            Full screen
          </button>
        </Show>
      </div>
    </div>
  )
}
