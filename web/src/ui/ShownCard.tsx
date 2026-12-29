import { Match, Show, Switch, createEffect, createResource, createSignal, on, onCleanup, onMount } from 'solid-js'
import Maximize2 from '~glyph/arrows-out-simple'
import X from 'lucide-solid/icons/x'
import { closes } from '../lib/nav'
import { errorText } from '../lib/action'
import { heightOf, isPage, keepHeight, pageText } from '../lib/shown'
import { mode } from '../lib/theme'
import { blobSrc } from '../lib/upload'
import type { ItemBody } from '../proto/ItemBody'
import { Btn } from './controls'
import { modal } from './modal'
import { Picture } from './pictures'

type Shown = Extract<ItemBody, { type: 'shown' }>

const typing = (el: EventTarget | null) => {
  return el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement || (el instanceof HTMLElement && el.isContentEditable)
}

export function ShownCard(props: { item: Shown }) {
  const title = () => props.item.title || props.item.file.name || ''
  return (
    <Switch>
      <Match when={isPage(props.item.file)}>
        <Page item={props.item} title={title()} />
      </Match>
      <Match when={true}>
        <figure class="my-3">
          <Picture
            class="max-h-[70vh] max-w-full rounded-xl border border-line object-contain"
            src={blobSrc(props.item.file.sha256, props.item.file.media_type)}
            alt={title()}
          />
          <figcaption class="mt-1.5 truncate text-[12.5px] text-mute">{title()}</figcaption>
        </figure>
      </Match>
    </Switch>
  )
}

function Page(props: { item: Shown; title: string }) {
  let box!: HTMLDivElement
  let frame: HTMLIFrameElement | undefined
  let closeBtn: HTMLButtonElement | undefined
  const sha = () => props.item.file.sha256
  const [height, setHeight] = createSignal(heightOf(sha()))
  const [full, setFull] = createSignal(false)
  const [over, setOver] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [html, { refetch }] = createResource(() => props.item.file, pageText)
  const [ready, setReady] = createSignal(false)
  const [stopped, setStopped] = createSignal(false)
  const problem = () =>
    stopped() ? 'Stopped, because it took the keyboard while you were typing.' : html.error ? errorText(html.error) : undefined
  const again = () => {
    setReady(false)
    if (stopped()) setStopped(false)
    else void refetch()
  }

  const heard = (e: MessageEvent) => {
    if (!frame || e.source !== frame.contentWindow) return
    if (e.data?.type === 'ready') setReady(true)
    if (e.data?.type === 'height' && !full()) setHeight(keepHeight(sha(), e.data.height) ?? height())
    if (e.data?.type === 'escape') setFull(false)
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
    if (ready() && text !== undefined) frame?.contentWindow?.postMessage({ type: 'page', html: text, mode: mode() }, '*')
  })
  createEffect(on(mode, (m) => frame?.contentWindow?.postMessage({ type: 'mode', mode: m }, '*'), { defer: true }))
  createEffect(() => {
    if (problem()) return
    if (!full()) return box.matches(':popover-open') ? box.hidePopover() : undefined
    box.showPopover()
    modal(box)
    onCleanup(() => box.removeAttribute('aria-modal'))
    closeBtn?.focus({ preventScroll: true })
  })
  closes(full, () => setFull(false), 'dialog')

  return (
    <div class="my-3">
      <div style={{ height: `${height()}px` }}>
        <Show
          when={!problem()}
          fallback={
            <div class="flex h-full items-center justify-center gap-3 rounded-xl border border-line text-[13px] text-mute">
              {problem()}
              <Btn small onClick={again}>
                {stopped() ? 'Run again' : 'Try again'}
              </Btn>
            </div>
          }
        >
          <div
            ref={box}
            popover={full() ? 'manual' : undefined}
            data-safe=""
            role={full() ? 'dialog' : undefined}
            aria-label={full() ? props.title : undefined}
            onPointerEnter={() => setOver(true)}
            onPointerLeave={() => setOver(false)}
            class="m-0 flex flex-col overflow-hidden bg-bg p-0 text-ink"
            classList={{
              'fixed inset-0 h-dvh max-h-none w-screen max-w-none border-0': full(),
              'h-full w-full rounded-xl border border-line': !full(),
            }}
          >
            <Show when={full()}>
              <div class="flex h-11 shrink-0 items-center gap-3 border-b border-line pr-1.5 pl-4">
                <span class="min-w-0 flex-1 truncate text-[13.5px] font-medium">{props.title}</span>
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
              src="/page.html"
              title={props.title}
              sandbox="allow-scripts allow-forms"
              referrerpolicy="no-referrer"
              inert={busy() && !over() && !full()}
              class="min-h-0 w-full flex-1 border-0"
              style={{ 'color-scheme': mode() }}
            />
            <Show when={full()}>
              <span tabindex="0" aria-hidden="true" onFocus={() => closeBtn?.focus()} />
            </Show>
          </div>
        </Show>
      </div>
      <div class="mt-1.5 flex items-center gap-3 text-[12.5px] text-mute">
        <span class="min-w-0 flex-1 truncate">{props.title}</span>
        <button
          type="button"
          onClick={() => setFull(true)}
          class="inline-flex shrink-0 items-center gap-1.5 rounded-md px-1.5 py-1 hover:bg-ink/5 hover:text-ink max-md:py-2"
        >
          <Maximize2 size={13} />
          Full screen
        </button>
      </div>
    </div>
  )
}
