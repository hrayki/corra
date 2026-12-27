import { For, Show } from 'solid-js'
import { Portal } from 'solid-js/web'
import X from 'lucide-solid/icons/x'
import { dismissToast, toasts } from '../lib/toast'

export function ToastHost() {
  return (
    <Show when={toasts().length > 0}>
      <Portal>
        <div
          aria-live="polite"
          class="pointer-events-none fixed right-4 bottom-4 z-50 flex max-w-sm flex-col gap-2 max-sm:right-3 max-sm:left-3"
        >
          <For each={toasts()}>
            {(t) => (
              <div
                class="pointer-events-auto flex items-start gap-2.5 rounded-xl border bg-raised px-3.5 py-2.5 text-[13px] shadow-[var(--shadow)]"
                classList={{
                  'border-bad/40 text-bad': t.tone === 'error',
                  'border-line text-ink': t.tone === 'info',
                }}
              >
                <span class="min-w-0 flex-1 leading-snug">{t.message}</span>
                <button
                  data-ui="button"
                  type="button"
                  aria-label="Dismiss"
                  class="-mt-0.5 -mr-1 flex size-6 shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/5 hover:text-ink"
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
