import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import KeyRound from 'lucide-solid/icons/key-round'
import { allowedNow, nameOf } from '../lib/access'
import { clock } from '../lib/format'
import { escapeCloses } from '../lib/keymap'
import { state } from '../lib/state'
import type { AccessAsk } from '../proto/AccessAsk'
import { EndNow, FileStays, Things } from './AccessCard'

type Allowed = { request: string; ask: AccessAsk; until: number }

const SETTLES_MS = 1000

function Row(props: { thread: string; card: Allowed; moved: boolean }) {
  const [error, setError] = createSignal('')
  return (
    <li class="flex items-center gap-3 border-t border-line px-4 py-3 first:border-t-0">
      <div class="min-w-0 flex-1">
        <div class="font-medium">Until {clock(props.card.until)}</div>
        <Things things={props.card.ask.things} />
        <FileStays thread={props.thread} ask={props.card.ask} />
        <Show when={error()}>
          <div class="mt-1.5 text-[12.5px] text-bad">{error()}</div>
        </Show>
      </div>
      <EndNow small thread={props.thread} request={props.card.request} ask={props.card.ask} disabled={props.moved} onError={setError} />
    </li>
  )
}

export function AccessMark(props: { thread: string; class: string }) {
  const allowed = () => allowedNow(state.live[props.thread]?.access)
  const ids = createMemo(() => allowed().map((c) => c.request))
  const count = () => allowed().reduce((n, c) => n + c.ask.things.length, 0)
  const label = () =>
    `Allowed for now: ${allowed()
      .flatMap((c) => c.ask.things.map(nameOf))
      .join(', ')}`
  const [open, setOpen] = createSignal(false)
  const [at, setAt] = createSignal({ right: 0, bottom: 0 })
  const [moved, setMoved] = createSignal(false)
  const order = createMemo(() => ids().join())
  createEffect(
    on(
      order,
      () => {
        setMoved(true)
        const settles = setTimeout(() => setMoved(false), SETTLES_MS)
        onCleanup(() => clearTimeout(settles))
      },
      { defer: true },
    ),
  )
  let button!: HTMLButtonElement
  const close = () => setOpen(false)
  escapeCloses(open, close)
  createEffect(() => {
    if (!allowed().length) close()
  })
  const toggle = () => {
    if (open()) return close()
    const r = button.getBoundingClientRect()
    setAt({ right: r.right, bottom: r.bottom })
    setOpen(true)
  }
  const style = (): JSX.CSSProperties => {
    const width = Math.min(340, window.innerWidth - 16)
    return {
      position: 'fixed',
      top: `${at().bottom + 6}px`,
      left: `${Math.max(8, Math.min(at().right - width, window.innerWidth - width - 8))}px`,
      width: `${width}px`,
      'max-height': `min(80vh, ${window.innerHeight - at().bottom - 14}px)`,
    }
  }
  return (
    <Show when={allowed().length}>
      <button
        data-ui="button"
        ref={button}
        type="button"
        class={props.class}
        classList={{ 'bg-ink/5 text-ink': open() }}
        aria-haspopup="dialog"
        aria-expanded={open()}
        aria-label={label()}
        title={label()}
        onClick={toggle}
      >
        <KeyRound size={13} class="shrink-0" />
        <Show when={count() > 1}>{count()}</Show>
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="dialog"
            aria-label="What this thread may use for now"
            data-ui="dialog"
            data-safe
            style={style()}
            class="z-50 overflow-y-auto rounded-xl border border-line text-[13px] shadow-[var(--shadow)]"
          >
            <ul>
              <For each={ids()}>
                {(id) => (
                  <Show when={allowed().find((c) => c.request === id)}>
                    {(card) => <Row thread={props.thread} card={card()} moved={moved()} />}
                  </Show>
                )}
              </For>
            </ul>
          </div>
        </Portal>
      </Show>
    </Show>
  )
}
