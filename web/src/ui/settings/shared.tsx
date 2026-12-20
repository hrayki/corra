import { Show, createResource, createRoot, createSignal, onCleanup, untrack, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Check from 'lucide-solid/icons/check'
import { call } from '../../lib/transport'
import { hubConnected } from '../../lib/state'
import { refreshCatalog } from '../../lib/catalog'
import { Btn, InlineConfirm, inputClass } from '../controls'
import { Row } from '../kit'
import { Dot } from '../status'
import { useAction } from '../../lib/action'

const [wanted, setWanted] = createSignal(false)
const [secretNames, secretsRes] = createRoot(() =>
  createResource(
    () => wanted() && hubConnected(),
    (up) => (up ? call({ op: 'list_secrets' }) : Promise.resolve([] as string[])),
  ),
)

export const hasSecret = (n: string) => {
  untrack(() => {
    if (!wanted()) setWanted(true)
  })
  return !!secretNames()?.includes(n)
}
export const refreshKeys = () => {
  void secretsRes.refetch()
  refreshCatalog()
}

export function useFlash() {
  const [on, setOn] = createSignal(false)
  let timer = 0
  onCleanup(() => window.clearTimeout(timer))
  return {
    on,
    flash: () => {
      setOn(true)
      window.clearTimeout(timer)
      timer = window.setTimeout(() => setOn(false), 2500)
    },
  }
}

export function FlashNote(props: { show: boolean; text?: string }) {
  return (
    <Show when={props.show}>
      <span role="status" class="inline-flex items-center gap-1 text-[12.5px] font-medium text-ok">
        <Check size={13} />
        {props.text ?? 'Saved'}
      </span>
    </Show>
  )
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
  const [flashText, setFlashText] = createSignal('Saved')
  const flash = useFlash()
  const { run, error, fail: setError } = useAction()
  const saved = () => hasSecret(props.name)
  const status = () => (saved() ? (props.savedText ?? 'Saved') : (props.unsetText ?? 'Not set'))
  const toggle = () => {
    setOpen(!open())
    setValue('')
    setError('')
  }
  const save = async () => {
    const ok = await run(async () => {
      await call({ op: 'set_secret', name: props.name, value: value() })
      setValue('')
      setOpen(false)
      refreshKeys()
    })
    if (ok) {
      setFlashText('Saved')
      flash.flash()
    }
    return ok
  }
  const remove = async () => {
    const ok = await run(async () => {
      await call({ op: 'delete_secret', name: props.name })
      setOpen(false)
      refreshKeys()
    })
    if (ok) {
      setFlashText('Removed')
      flash.flash()
    }
    return ok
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
              <FlashNote show={flash.on()} text={flashText()} />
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
          <FlashNote show={flash.on()} text={flashText()} />
        </Show>
        <Btn small kind={open() ? 'ghost' : 'plain'} class={props.icon ? 'min-w-[4.5rem]' : 'ml-2 min-w-[4.5rem]'} onClick={toggle}>
          {open() ? 'Cancel' : saved() ? 'Replace' : 'Add'}
        </Btn>
      </Row>
      <Show when={open()}>
        <div class="flex flex-wrap items-center gap-2 bg-panel px-4 py-3" classList={{ 'sm:pl-[60px]': props.indent || !!props.icon }}>
          <input
            data-ui="input"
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
            <InlineConfirm
              label="Remove"
              confirmLabel="Remove key"
              danger
              kind="danger-ghost"
              detail={`${props.label} stops working in threads until a new value is saved.`}
              onConfirm={remove}
            />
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
  const { run } = useAction(props.onError)
  const flash = useFlash()
  const [draft, setDraft] = createSignal<string | null>(null)
  let seq = 0
  const saved = () => (props.saved === null ? '' : String(props.saved))
  const shown = () => draft() ?? saved()
  const commit = async (v: string) => {
    if (v && !WHOLE.test(v)) {
      props.onError(props.invalid)
      return
    }
    const mine = ++seq
    setDraft(v)
    const ok = await run(async () => {
      await props.save(v ? Number(v) : null)
      if (mine === seq) setDraft(null)
    })
    if (ok) flash.flash()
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
    <span class="inline-flex items-center gap-2">
      <input
        data-ui="input"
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
      <FlashNote show={flash.on()} />
    </span>
  )
}

export const code = 'font-mono text-[12px] whitespace-nowrap'

export function LinkBtn(props: { href: string; children: JSX.Element }) {
  return (
    <a
      href={props.href}
      class="inline-flex h-7 shrink-0 items-center justify-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[12.5px] font-medium whitespace-nowrap transition-colors duration-100 hover:border-faint"
    >
      {props.children}
    </a>
  )
}

export function ExtLink(props: { href: string; label: string }) {
  return (
    <a
      href={props.href}
      target="_blank"
      rel="noreferrer"
      class="inline-flex items-center gap-0.5 text-ink underline decoration-line underline-offset-2 hover:decoration-ink"
    >
      {props.label}
      <ArrowUpRight size={12} />
    </a>
  )
}
