import { For, Show, createEffect, onCleanup } from 'solid-js'
import { Portal } from 'solid-js/web'
import X from 'lucide-solid/icons/x'
import { clearOfBars } from '../lib/bottom'
import { keyLabel, pressed, useKeys } from '../lib/keymap'
import { beside } from '../lib/popover'
import { boxNow } from '../lib/spot'
import { dismissToast, holdToast, toasts, undoToast, type ToastItem } from '../lib/toast'

const WIDEST = 384
const EDGE = 16

const writing = (el: Element | null) =>
  el instanceof HTMLElement &&
  (el.isContentEditable || (el.matches('textarea, input:not([type=checkbox])') && !!(el as HTMLInputElement).value))

function Toast(props: { toast: ToastItem }) {
  const t = props.toast
  return (
    <div
      onPointerEnter={() => holdToast(t.id, true)}
      onPointerLeave={() => holdToast(t.id, false)}
      onFocusIn={() => holdToast(t.id, true)}
      onFocusOut={() => holdToast(t.id, false)}
      class="pointer-events-auto flex items-start gap-2.5 rounded-xl border bg-raised px-3.5 py-2.5 text-[13px] shadow-[var(--shadow)]"
      classList={{
        'border-bad/40 text-bad': t.tone === 'error',
        'border-line text-ink': t.tone === 'info',
      }}
    >
      <span class="min-w-0 flex-1 leading-snug">{t.message}</span>
      <Show when={t.undo}>
        <button
          data-ui="button"
          type="button"
          class="relative tap -my-1 flex h-7 shrink-0 items-center gap-2 rounded-md px-2 font-medium hover:bg-ink/5"
          onClick={() => undoToast(t.id)}
        >
          Undo
          <kbd class="font-mono text-[11px] font-normal text-mute pointer-coarse:hidden">{keyLabel('mod+z')}</kbd>
        </button>
      </Show>
      <button
        data-ui="button"
        type="button"
        aria-label="Dismiss"
        class="relative tap -mt-0.5 -mr-1 flex size-6 shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/5 hover:text-ink"
        onClick={() => dismissToast(t.id)}
      >
        <X size={13} />
      </button>
    </div>
  )
}

function Answers(props: { toasts: ToastItem[] }) {
  let box!: HTMLDivElement
  const place = () => {
    const at = props.toasts.at(-1)?.at
    if (!at) return
    const { left, top } = beside(boxNow(at), { w: box.offsetWidth, h: box.offsetHeight })
    box.style.left = `${left}px`
    box.style.top = `${top}px`
  }
  createEffect(() => {
    place()
    const sizes = new ResizeObserver(place)
    sizes.observe(box)
    window.addEventListener('resize', place)
    window.addEventListener('scroll', place, true)
    onCleanup(() => {
      sizes.disconnect()
      window.removeEventListener('resize', place)
      window.removeEventListener('scroll', place, true)
    })
  })
  return (
    <div
      ref={box}
      aria-live="polite"
      class="pointer-events-none fixed z-[60] flex w-max max-w-[min(24rem,calc(100vw-1rem))] flex-col gap-2"
    >
      <For each={props.toasts}>{(t) => <Toast toast={t} />}</For>
    </div>
  )
}

export function ToastHost() {
  useKeys('global', (e) => pressed(e, 'mod+z') && !writing(document.activeElement) && undoToast(), {
    when: () => toasts().some((t) => t.undo),
  })
  const bottom = () => clearOfBars(window.innerWidth - WIDEST - EDGE, window.innerWidth - EDGE)
  const answers = () => toasts().filter((t) => t.at)
  const news = () => toasts().filter((t) => !t.at)
  return (
    <>
      <Show when={news().length > 0}>
        <Portal>
          <div
            aria-live="polite"
            style={{ bottom: `${bottom() ? bottom() + 8 : EDGE}px` }}
            class="pointer-events-none fixed right-4 z-50 flex max-w-sm flex-col gap-2 max-sm:right-3 max-sm:left-3"
          >
            <For each={news()}>{(t) => <Toast toast={t} />}</For>
          </div>
        </Portal>
      </Show>
      <Show when={answers().length > 0}>
        <Portal>
          <Answers toasts={answers()} />
        </Portal>
      </Show>
    </>
  )
}
