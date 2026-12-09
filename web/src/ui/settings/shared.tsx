import { For, Show, createResource, createRoot, createSignal, type JSX } from 'solid-js'
import Plus from 'lucide-solid/icons/plus'
import { call, state } from '../../lib/store'
import { refreshCatalog } from '../../lib/catalog'
import { Btn, IconBtn, inputClass, type BtnKind } from '../bits'

export function Page(props: { title: string; subtitle?: string; action?: JSX.Element; children: JSX.Element }) {
  return (
    <div>
      <header class="mb-7 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
        <div class="min-w-0 flex-1 basis-56">
          <h1 class="text-[20px] font-semibold tracking-tight">{props.title}</h1>
          <Show when={props.subtitle}>
            <p class="mt-1 text-[13.5px] text-mute">{props.subtitle}</p>
          </Show>
        </div>
        {props.action}
      </header>
      <div class="space-y-8">{props.children}</div>
    </div>
  )
}

export function Section(props: { title: string; hint?: JSX.Element; note?: JSX.Element; children: JSX.Element }) {
  return (
    <section>
      <h2 class="mb-2.5 flex flex-wrap items-baseline gap-x-2.5 px-1 text-[13.5px] font-semibold">
        {props.title}
        <Show when={props.hint}>
          <span class="text-[12.5px] font-normal text-mute">{props.hint}</span>
        </Show>
      </h2>
      {props.children}
      <Show when={props.note}>
        <p class="mt-2 px-1 text-[12.5px] text-mute">{props.note}</p>
      </Show>
    </section>
  )
}

export function Card(props: { children: JSX.Element }) {
  return (
    <div class="divide-y divide-line rounded-xl border border-line bg-raised [&>*:first-child]:rounded-t-[11px] [&>*:last-child]:rounded-b-[11px]">
      {props.children}
    </div>
  )
}

export function IconBox(props: { children: JSX.Element; tone?: 'accent' | 'warn' }) {
  return (
    <span
      class="flex size-8 shrink-0 items-center justify-center rounded-lg"
      classList={{
        'bg-ink/[0.05] text-mute': !props.tone,
        'bg-accent/10 text-accent': props.tone === 'accent',
        'bg-warn/10 text-warn': props.tone === 'warn',
      }}
    >
      {props.children}
    </span>
  )
}

export function Row(props: {
  icon?: JSX.Element
  title: JSX.Element
  detail?: JSX.Element
  children?: JSX.Element
  inset?: boolean
  indent?: boolean
  wide?: boolean
}) {
  return (
    <div
      class="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3"
      classList={{ 'bg-panel': props.inset, 'sm:pl-[60px]': props.indent }}
    >
      <div class="flex min-w-0 flex-1 items-center gap-3" classList={{ 'basis-52': !props.wide, 'basis-full sm:basis-52': props.wide }}>
        {props.icon}
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-[13.5px] font-medium">{props.title}</div>
          <Show when={props.detail}>
            <div class="text-[12.5px] text-mute">{props.detail}</div>
          </Show>
        </div>
      </div>
      <Show when={props.children}>
        <div class="flex shrink-0 flex-wrap items-center gap-2 text-[13px] max-sm:ml-auto">{props.children}</div>
      </Show>
    </div>
  )
}

export function AddRow(props: { label: string; disabled?: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      class="flex w-full items-center gap-2 px-4 py-3 text-left text-[13px] text-mute hover:bg-ink/[0.025] hover:text-ink disabled:opacity-40 max-md:min-h-12"
      disabled={props.disabled}
      onClick={props.onClick}
    >
      <Plus size={15} />
      {props.label}
    </button>
  )
}

export type Tone = 'ok' | 'warn' | 'bad' | 'accent' | 'off'

export function Dot(props: { tone: Tone; text: JSX.Element }) {
  return (
    <span class="inline-flex min-w-0 items-start gap-1.5 text-[12.5px] font-normal text-mute">
      <span
        class="mt-[6.5px] size-1.5 shrink-0 rounded-full"
        classList={{
          'bg-ok': props.tone === 'ok',
          'bg-warn': props.tone === 'warn',
          'bg-bad': props.tone === 'bad',
          'bg-accent': props.tone === 'accent',
          'border border-faint': props.tone === 'off',
        }}
      />
      <span classList={{ 'text-bad': props.tone === 'bad' }}>{props.text}</span>
    </span>
  )
}

export function Toggle(props: { on: boolean; label: string; disabled?: boolean; onChange: (on: boolean) => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.on}
      aria-label={props.label}
      disabled={props.disabled}
      class="relative inline-flex h-6 w-10 shrink-0 items-center rounded-full transition-colors duration-150 disabled:opacity-40"
      classList={{ 'bg-accent': props.on, 'bg-ink/20': !props.on }}
      onClick={() => props.onChange(!props.on)}
    >
      <span
        class="absolute left-0.5 size-5 rounded-full bg-white shadow-sm transition-transform duration-150 motion-reduce:transition-none"
        classList={{ 'translate-x-4': props.on }}
      />
    </button>
  )
}

export function Segmented<T extends string | boolean>(props: {
  label: string
  value: T
  options: { value: T; label: string }[]
  onChange: (v: T) => void
}) {
  return (
    <div role="group" aria-label={props.label} class="inline-flex max-w-full flex-wrap rounded-lg bg-panel p-0.5 ring-1 ring-line/80">
      <For each={props.options}>
        {(o) => (
          <button
            type="button"
            class="h-7 rounded-md px-3 text-[13px]"
            classList={{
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

export function Problem(props: { text: string }) {
  return (
    <Show when={props.text}>
      <p class="mt-2 px-1 text-[12.5px] text-bad">{props.text}</p>
    </Show>
  )
}

export function InlineConfirm(props: {
  label: string
  confirmLabel?: string
  danger?: boolean
  kind?: BtnKind
  disabled?: boolean
  icon?: JSX.Element
  class?: string
  title?: string
  onConfirm: () => Promise<unknown> | void
}) {
  const [asking, setAsking] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const go = async () => {
    if (busy()) return
    setBusy(true)
    try {
      await props.onConfirm()
      setAsking(false)
    } finally {
      setBusy(false)
    }
  }
  return (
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
              onClick={() => setAsking(true)}
            >
              {props.label}
            </Btn>
          }
        >
          <IconBtn label={props.label} disabled={props.disabled} class="max-md:size-10" onClick={() => setAsking(true)}>
            {props.icon}
          </IconBtn>
        </Show>
      }
    >
      <span class="inline-flex items-center gap-1">
        <Btn small kind={props.danger ? 'danger' : 'primary'} class={props.class} disabled={busy()} onClick={() => void go()}>
          {busy() ? '…' : (props.confirmLabel ?? props.label)}
        </Btn>
        <Btn small kind="ghost" class={props.class} disabled={busy()} onClick={() => setAsking(false)}>
          Cancel
        </Btn>
      </span>
    </Show>
  )
}

const [secretNames, secretsRes] = createRoot(() =>
  createResource(
    () => state.conn === 'open',
    (up) => (up ? call<string[]>({ op: 'list_secrets' }) : Promise.resolve([] as string[])),
  ),
)

export { secretNames }
export const hasSecret = (n: string) => !!secretNames()?.includes(n)
export const refreshKeys = () => {
  void secretsRes.refetch()
  refreshCatalog()
}

export function KeyRow(props: {
  name: string
  label: string
  hint?: JSX.Element
  icon?: JSX.Element
  savedText?: string
  unsetText?: string
  indent?: boolean
  inset?: boolean
}) {
  const [open, setOpen] = createSignal(false)
  const [value, setValue] = createSignal('')
  const [error, setError] = createSignal('')
  const saved = () => hasSecret(props.name)
  const status = () => (saved() ? (props.savedText ?? 'Saved') : (props.unsetText ?? 'Not set'))
  const toggle = () => {
    setOpen(!open())
    setValue('')
    setError('')
  }
  const save = async () => {
    setError('')
    try {
      await call({ op: 'set_secret', name: props.name, value: value() })
      setValue('')
      setOpen(false)
      refreshKeys()
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const remove = async () => {
    setError('')
    try {
      await call({ op: 'delete_secret', name: props.name })
      setOpen(false)
      refreshKeys()
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <>
      <Row
        icon={props.icon}
        wide={!!props.icon}
        title={
          props.icon ? (
            <>
              {props.label}
              <Dot tone={saved() ? 'ok' : 'off'} text={status()} />
            </>
          ) : (
            props.label
          )
        }
        detail={props.hint}
        indent={props.indent}
        inset={props.inset}
      >
        <Show when={!props.icon}>
          <Dot tone={saved() ? 'ok' : 'off'} text={status()} />
        </Show>
        <Btn small kind={open() ? 'ghost' : 'plain'} class={props.icon ? 'min-w-[4.5rem]' : 'ml-2 min-w-[4.5rem]'} onClick={toggle}>
          {open() ? 'Cancel' : saved() ? 'Replace' : 'Add'}
        </Btn>
      </Row>
      <Show when={open()}>
        <div class="flex flex-wrap items-center gap-2 bg-panel px-4 py-3" classList={{ 'sm:pl-[60px]': props.indent || !!props.icon }}>
          <input
            class={`${inputClass} min-w-48 flex-1`}
            type="password"
            autocomplete="off"
            autofocus
            aria-label={props.label}
            placeholder="Paste the value"
            value={value()}
            onInput={(e) => setValue(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && value() && void save()}
          />
          <Btn kind="primary" disabled={!value()} onClick={() => void save()}>
            Save
          </Btn>
          <Show when={saved()}>
            <InlineConfirm label="Remove" confirmLabel="Remove key" danger kind="danger-ghost" onConfirm={remove} />
          </Show>
          <Show when={error()}>
            <p class="w-full text-[12.5px] text-bad">{error()}</p>
          </Show>
        </div>
      </Show>
    </>
  )
}

const WHOLE = /^[1-9][0-9]*$/

export function DaysField(props: {
  label: string
  saved: number | null
  invalid: string
  save: (v: number | null) => Promise<unknown>
  onError: (e: string) => void
}) {
  const [draft, setDraft] = createSignal<string | null>(null)
  let seq = 0
  const saved = () => (props.saved === null ? '' : String(props.saved))
  const shown = () => draft() ?? saved()
  const commit = async (v: string) => {
    if (v && !WHOLE.test(v)) {
      props.onError(props.invalid)
      return
    }
    props.onError('')
    const mine = ++seq
    setDraft(v)
    try {
      await props.save(v ? Number(v) : null)
      if (mine === seq) setDraft(null)
    } catch (e) {
      props.onError((e as Error).message)
    }
  }
  const typed = () => {
    const v = draft()?.trim()
    if (v === undefined) return
    if (v === saved()) setDraft(null)
    else void commit(v)
  }
  const step = (by: number) => {
    const v = shown().trim()
    const base = WHOLE.test(v) ? Number(v) : (props.saved ?? 0)
    const next = base + by
    void commit(next < 1 ? '' : String(next))
  }
  return (
    <input
      aria-label={props.label}
      class={`${inputClass} w-16 text-right tabular-nums max-md:h-10`}
      inputmode="numeric"
      placeholder="never"
      value={shown()}
      onInput={(e) => setDraft(e.currentTarget.value)}
      onBlur={typed}
      onKeyDown={(e) => {
        if (e.key === 'Enter') typed()
        else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
          e.preventDefault()
          step(e.key === 'ArrowUp' ? 1 : -1)
        }
      }}
    />
  )
}
