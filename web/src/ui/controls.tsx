import { ErrorBoundary, For, Show, createEffect, createSignal, type JSX } from 'solid-js'
import ChevronsUpDown from 'lucide-solid/icons/chevrons-up-down'
import Plus from 'lucide-solid/icons/plus'
import { closes } from '../lib/nav'
import { useAction } from '../lib/action'
import { Menu, type MenuItem } from './menus'

export type BtnKind = 'primary' | 'plain' | 'ghost' | 'danger' | 'danger-ghost'

type BtnProps = {
  kind?: BtnKind
  free?: boolean
  type?: 'button' | 'submit'
  small?: boolean
  disabled?: boolean
  title?: string
  class?: string
  onClick?: (e: MouseEvent) => unknown
  children: JSX.Element
}

export function Btn(props: BtnProps) {
  const kind = () => props.kind ?? 'plain'
  const [waiting, setWaiting] = createSignal(false)
  const press = (e: MouseEvent) => {
    const doing = props.onClick?.(e)
    if (!(doing instanceof Promise)) return
    setWaiting(true)
    void doing.finally(() => setWaiting(false))
  }
  return (
    <button
      data-ui="button"
      type={props.type ?? 'button'}
      title={props.title}
      disabled={props.disabled || waiting()}
      data-free={props.free ? '' : undefined}
      onClick={press}
      class={`relative tap inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg font-medium whitespace-nowrap transition-colors duration-100 disabled:opacity-40 ${
        props.small ? 'h-7 px-2.5 text-[12.5px]' : 'h-8 px-3 text-[13px]'
      } ${props.class ?? ''}`}
      classList={{
        'bg-ink text-bg hover:opacity-90': kind() === 'primary',
        'border border-line bg-raised hover:border-faint': kind() === 'plain',
        'text-mute hover:bg-ink/5 hover:text-ink': kind() === 'ghost',
        'border border-bad/40 text-bad hover:bg-bad/10': kind() === 'danger',
        'text-bad hover:bg-bad/10': kind() === 'danger-ghost',
      }}
    >
      {props.children}
    </button>
  )
}

export function IconBtn(props: {
  label: string
  active?: boolean
  disabled?: boolean
  onClick?: (e: MouseEvent) => void
  class?: string
  children: JSX.Element
}) {
  return (
    <button
      data-ui="button"
      type="button"
      aria-label={props.label}
      title={props.label}
      disabled={props.disabled}
      onClick={props.onClick}
      class={`inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/5 hover:text-ink disabled:pointer-events-none disabled:opacity-40 ${props.class ?? ''}`}
      classList={{ 'bg-ink/5 text-ink': props.active }}
    >
      {props.children}
    </button>
  )
}

export const inputClass = 'h-8 min-w-0 rounded-lg border border-line bg-raised px-2.5 text-[13px] placeholder:text-faint focus:border-faint'

export const takesFocus = (el: HTMLElement) => void (matchMedia('(pointer: coarse)').matches || queueMicrotask(() => el.focus()))

export const addRowClass =
  'flex w-full items-center gap-3 px-4 py-3 text-left text-[13px] text-mute hover:bg-ink/[0.025] hover:text-ink disabled:opacity-40 max-md:min-h-12'

export function AddLabel(props: { label: string }) {
  return (
    <>
      <span class="flex w-5 shrink-0 justify-center">
        <Plus size={15} />
      </span>
      {props.label}
    </>
  )
}

export function AddRow(props: { label: string; disabled?: boolean; onClick: () => void }) {
  return (
    <button data-ui="button" type="button" class={addRowClass} disabled={props.disabled} onClick={props.onClick}>
      <AddLabel label={props.label} />
    </button>
  )
}

export function Toggle(props: { on: boolean; label: string; disabled?: boolean; onChange: (on: boolean) => void }) {
  const [asked, setAsked] = createSignal<boolean>()
  createEffect(() => props.disabled || setAsked(undefined))
  const on = () => asked() ?? props.on
  return (
    <button
      data-ui="button"
      type="button"
      role="switch"
      aria-checked={on()}
      aria-label={props.label}
      disabled={props.disabled && asked() === undefined}
      class="relative tap inline-flex h-6 w-10 shrink-0 items-center rounded-full transition-colors duration-150 disabled:opacity-40"
      classList={{ 'bg-accent': on(), 'bg-ink/20': !on() }}
      onClick={() => {
        if (props.disabled) return
        const next = setAsked(!on())
        props.onChange(next)
        if (!props.disabled) setAsked(undefined)
      }}
    >
      <span
        class="absolute left-0.5 size-5 rounded-full bg-white shadow-sm transition-transform duration-150 motion-reduce:transition-none"
        classList={{ 'translate-x-4': on() }}
      />
    </button>
  )
}

export function Segmented<T extends string | boolean>(props: {
  label: string
  value: T
  options: { value: T; label: string }[]
  fill?: boolean
  onChange: (v: T) => void
}) {
  return (
    <div
      role="group"
      aria-label={props.label}
      class="inline-flex max-w-full rounded-lg bg-panel p-0.5 ring-1 ring-line/80"
      classList={{ 'flex-wrap': !props.fill, 'max-sm:flex max-sm:w-full': !!props.fill }}
    >
      <For each={props.options}>
        {(o) => (
          <button
            data-ui="button"
            type="button"
            class="relative tap h-7 rounded-md text-[13px]"
            classList={{
              'px-3': !props.fill,
              'px-1 max-sm:flex-auto sm:px-3': !!props.fill,
              'bg-raised font-medium text-ink shadow-sm ring-1 ring-ink/[0.08]': props.value === o.value,
              'text-mute hover:text-ink': props.value !== o.value,
            }}
            aria-pressed={props.value === o.value}
            onClick={() => props.onChange(o.value)}
          >
            {o.label}
          </button>
        )}
      </For>
    </div>
  )
}

export type Choice<T> = { label: string; detail?: string; value: T }

export const quietMenu =
  'inline-flex h-8 items-center gap-1.5 rounded-lg px-2 text-[13px] text-mute transition-colors duration-100 hover:bg-ink/5 hover:text-ink disabled:opacity-40 max-md:h-10'

export function Pick<T>(props: {
  label: string
  shown: string
  choices: Choice<T>[]
  other?: { unit: string; start: string; read: (raw: string) => T | undefined; wrong: string }
  disabled?: boolean
  save: (value: T) => Promise<unknown>
  onError: (message: string) => void
}) {
  const [typing, setTyping] = createSignal<string | null>(null)
  const { run, busy } = useAction((message) => props.onError(message))
  const cancel = () => {
    setTyping(null)
    props.onError('')
  }
  closes(() => typing() !== null, cancel)
  const save = async (value: T) => {
    if (await run(() => props.save(value))) setTyping(null)
  }
  const commit = () => {
    const raw = typing()?.trim()
    if (raw === undefined || busy()) return
    if (!raw || raw === props.other?.start) return cancel()
    const value = props.other?.read(raw)
    if (value === undefined) props.onError(props.other?.wrong ?? '')
    else void save(value)
  }
  const items = (): MenuItem[] => {
    const list: MenuItem[] = props.choices.map((c) => ({
      label: c.label,
      detail: c.detail,
      checked: c.label === props.shown,
      onSelect: () => void save(c.value),
    }))
    const other = props.other
    return other ? [...list, 'sep', { label: 'Another number…', onSelect: () => setTyping(other.start) }] : list
  }
  return (
    <Show
      when={typing() !== null}
      fallback={
        <Menu label={props.label} align="end" disabled={props.disabled || busy()} class={`${quietMenu} -mr-2 tabular-nums`} items={items()}>
          {props.shown}
          <ChevronsUpDown size={13} class="text-faint" />
        </Menu>
      }
    >
      <span class="inline-flex items-center gap-2">
        <input
          data-ui="input"
          ref={(el) => queueMicrotask(() => el.select())}
          aria-label={props.label}
          class={`${inputClass} w-24 text-right tabular-nums max-md:h-10`}
          inputmode="numeric"
          disabled={busy()}
          value={typing() ?? ''}
          onInput={(e) => setTyping(e.currentTarget.value)}
          onBlur={commit}
          onKeyDown={(e) => e.key === 'Enter' && commit()}
        />
        <span class="text-mute">{props.other?.unit}</span>
      </span>
    </Show>
  )
}

export function InlineConfirm(props: {
  label: string
  confirmLabel?: string
  detail?: string
  danger?: boolean
  kind?: BtnKind
  disabled?: boolean
  icon?: JSX.Element
  class?: string
  title?: string
  onConfirm: () => Promise<unknown> | void
  onCancel?: () => void
}) {
  const [asking, setAsking] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  let box!: HTMLSpanElement
  const ask = (now: boolean) => {
    setAsking(now)
    queueMicrotask(() => [...box.querySelectorAll('button')].at(-1)?.focus())
  }
  const around = () => {
    const out: Element[] = []
    for (let el: Element | null = box; el && el !== document.body; el = el.parentElement) out.push(el)
    return out
  }
  const cancel = () => {
    ask(false)
    props.onCancel?.()
  }
  const go = async () => {
    if (busy()) return
    const within = around()
    setBusy(true)
    try {
      if ((await props.onConfirm()) === false) return
      setAsking(false)
      queueMicrotask(() => {
        if (document.activeElement && document.activeElement !== document.body) return
        const near = within.find((el) => el.isConnected && el.querySelector('button:not(:disabled)'))
        near?.querySelector<HTMLElement>('button:not(:disabled)')?.focus({ preventScroll: true })
      })
    } finally {
      setBusy(false)
    }
  }
  return (
    <span ref={box} class="contents" onKeyDown={(e) => e.key === 'Escape' && asking() && !busy() && cancel()}>
      <Show
        when={asking()}
        fallback={
          <Show
            when={props.icon}
            fallback={
              <Btn
                small
                kind={props.kind ?? 'ghost'}
                class={props.class}
                title={props.title}
                disabled={props.disabled}
                onClick={() => ask(true)}
              >
                {props.label}
              </Btn>
            }
          >
            <IconBtn label={props.label} disabled={props.disabled} class="max-md:size-10" onClick={() => ask(true)}>
              {props.icon}
            </IconBtn>
          </Show>
        }
      >
        <span class="inline-flex flex-col items-start gap-1.5">
          <span class="inline-flex flex-wrap items-center gap-1">
            <Btn small kind={props.danger ? 'danger' : 'primary'} class={props.class} disabled={busy()} onClick={() => void go()}>
              {busy() ? '…' : (props.confirmLabel ?? props.label)}
            </Btn>
            <Btn small kind="ghost" class={props.class} disabled={busy()} onClick={cancel}>
              Cancel
            </Btn>
          </span>
          <Show when={props.detail}>
            <span class="max-w-72 text-left text-[12px] leading-snug font-normal text-mute">{props.detail}</span>
          </Show>
        </span>
      </Show>
    </span>
  )
}

export function LazyPane(props: { what?: string; backHref?: string; onClose?: () => void; class?: string; children: JSX.Element }) {
  return (
    <ErrorBoundary
      fallback={(_err, reset) => (
        <div class={`flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-[13px] text-mute ${props.class ?? ''}`}>
          <p>Couldn&apos;t load {props.what ?? 'this view'}. Check your connection and try again.</p>
          <div class="flex items-center gap-3">
            <Btn small onClick={reset}>
              Try again
            </Btn>
            <Show when={props.onClose}>
              {(close) => (
                <Btn small kind="ghost" onClick={() => close()()}>
                  Close
                </Btn>
              )}
            </Show>
            <Show when={props.backHref}>
              {(to) => (
                <a
                  href={to()}
                  data-nav="back"
                  class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink md:hidden"
                >
                  Back
                </a>
              )}
            </Show>
          </div>
        </div>
      )}
    >
      {props.children}
    </ErrorBoundary>
  )
}
