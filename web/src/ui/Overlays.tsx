import { For, Show } from 'solid-js'
import { Portal } from 'solid-js/web'
import X from 'lucide-solid/icons/x'
import { clearOfBars } from '../lib/bottom'
import { keyLabel, pressed, useKeys } from '../lib/keymap'
import { dismissToast, holdToast, toasts, undoToast } from '../lib/toast'

const WIDEST = 384
const EDGE = 16

const writing = (el: Element | null) =>
  el instanceof HTMLElement &&
  (el.isContentEditable || (el.matches('textarea, input:not([type=checkbox])') && !!(el as HTMLInputElement).value))

export function ToastHost() {
  useKeys('global', (e) => pressed(e, 'mod+z') && !writing(document.activeElement) && undoToast(), {
    when: () => toasts().some((t) => t.undo),
  })
  const bottom = () => clearOfBars(window.innerWidth - WIDEST - EDGE, window.innerWidth - EDGE)
  return (
    <Show when={toasts().length > 0}>
      <Portal>
        <div
          aria-live="polite"
          style={{ bottom: `${bottom() ? bottom() + 8 : EDGE}px` }}
          class="pointer-events-none fixed right-4 z-50 flex max-w-sm flex-col gap-2 max-sm:right-3 max-sm:left-3"
        >
          <For each={toasts()}>
            {(t) => (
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
            )}
          </For>
        </div>
      </Portal>
    </Show>
  )
}
