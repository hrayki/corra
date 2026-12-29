import { Show, createEffect, createRoot, createSignal, onCleanup, untrack, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Check from 'lucide-solid/icons/check'
import Copy from '~glyph/copy-simple'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { hubConnected, state } from '../../lib/state'
import { refreshCatalog } from '../../lib/catalog'
import { now } from '../../lib/now'
import { useAction } from '../../lib/action'
import type { HarnessInfo } from '../../proto/HarnessInfo'
import type { Reach } from '../../proto/Reach'
import type { SharedAgentSettings } from '../../proto/SharedAgentSettings'
import type { SharedReach } from '../../proto/SharedReach'
import { Btn, InlineConfirm, inputClass, takesFocus } from '../controls'
import { Row } from '../kit'
import { Dot } from '../status'

const [wanted, setWanted] = createSignal(false)
const secretNames = createRoot(() =>
  createKept(
    'secret-names',
    () => wanted() && {},
    () => call({ op: 'list_secrets' }),
    { when: hubConnected },
  ),
)

export const hasSecret = (n: string) => {
  untrack(() => {
    if (!wanted()) setWanted(true)
  })
  return !!secretNames.value()?.includes(n)
}

export const secretsKnown = () => secretNames.value() !== undefined || !!secretNames.error()

export const CHECKING = { tone: 'off', text: 'Checking…' } as const
export const refreshKeys = () => {
  void secretNames.ask()
  refreshCatalog()
}

const NONE: SharedAgentSettings = {
  rules: '',
  skills: [],
  git_name: '',
  git_email: '',
  memory: false,
  attribution: false,
  telemetry: false,
}

export const shared = (): SharedAgentSettings => state.settings?.agents ?? NONE

export const listed = (names: string[]) =>
  names.length < 2 ? (names[0] ?? '') : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`

export function reaching(key: keyof SharedReach, reach: Reach): { text: string; one: boolean } | undefined {
  const found = state.harnesses.filter((h: HarnessInfo) => h.shared[key] === reach).map((h) => h.name)
  return found.length ? { text: listed(found), one: found.length === 1 } : undefined
}

export const counted = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`

export const withCurrent = (numbers: number[], current: number | null | undefined) =>
  [...new Set([...numbers, ...(current ? [current] : [])])].sort((a, b) => a - b)

export function wholeNumber(raw: string, least: number, most: number): number | undefined {
  const text = raw.replace(/[\s,_]/g, '')
  const n = /^[0-9]+$/.test(text) ? Number(text) : NaN
  return Number.isSafeInteger(n) && n >= least && n <= most ? n : undefined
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

export function KeyRow(props: { name: string; label: string; hint?: JSX.Element; adding?: boolean }) {
  const [open, setOpen] = createSignal(untrack(() => !!props.adding && !hasSecret(props.name)))
  const [value, setValue] = createSignal('')
  const flash = useFlash()
  const { run, busy, error, fail: setError } = useAction()
  const saved = () => hasSecret(props.name)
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
    if (ok) flash.flash()
    return ok
  }
  const remove = () =>
    run(async () => {
      await call({ op: 'delete_secret', name: props.name })
      setOpen(false)
      refreshKeys()
    })
  return (
    <div>
      <Row
        indent
        title={
          <>
            {props.label}
            <Show
              when={flash.on()}
              fallback={<Dot {...(secretsKnown() ? { tone: saved() ? 'ok' : 'off', text: saved() ? 'Saved' : 'Not set' } : CHECKING)} />}
            >
              <FlashNote show />
            </Show>
          </>
        }
        detail={props.hint}
      >
        <Btn small kind={open() ? 'ghost' : 'plain'} class="min-w-[4.5rem] max-md:h-10" onClick={toggle}>
          {open() ? 'Cancel' : saved() ? 'Replace' : 'Add'}
        </Btn>
      </Row>
      <Show when={open()}>
        <div class="flex flex-wrap items-center gap-2 px-4 pb-3 sm:pl-[var(--indent,1rem)]">
          <input
            data-ui="input"
            class={`${inputClass} min-w-48 flex-1 max-md:h-10`}
            type="password"
            autocomplete="off"
            ref={takesFocus}
            aria-label={props.label}
            placeholder="Paste the value"
            value={value()}
            onInput={(e) => setValue(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && value() && void save()}
          />
          <Btn kind="primary" class="max-md:h-10" disabled={!value() || busy()} onClick={() => void save()}>
            Save
          </Btn>
          <Show when={saved()}>
            <InlineConfirm
              label="Remove"
              confirmLabel="Remove key"
              danger
              kind="danger-ghost"
              class="max-md:h-10"
              detail={`${props.label} stops working in threads until a new value is saved.`}
              onConfirm={remove}
            />
          </Show>
          <Show when={error()}>
            <p class="w-full text-[12.5px] text-bad">{error()}</p>
          </Show>
        </div>
      </Show>
    </div>
  )
}

export function SignInCode(props: { code: string; url: string; expires: number; note?: string }) {
  const [copied, setCopied] = createSignal(false)
  const [error, setError] = createSignal('')
  let timer = 0
  onCleanup(() => window.clearTimeout(timer))
  createEffect(() => {
    if (props.code) setCopied(false)
  })
  const copy = async () => {
    window.clearTimeout(timer)
    try {
      await navigator.clipboard.writeText(props.code)
      setError('')
      setCopied(true)
      timer = window.setTimeout(() => setCopied(false), 2000)
    } catch {
      setError("Couldn't copy the code. Type it there instead.")
    }
  }
  const left = () => {
    const ms = props.expires - now()
    return ms <= 0 ? 'Code expired. Cancel and start again.' : `Code expires in ${Math.ceil(ms / 60000)} min`
  }
  return (
    <div class="px-4 py-3 text-[12.5px] text-mute sm:pl-[var(--indent,1rem)]">
      <div>
        Enter this code at <ExtLink href={props.url} label={props.url.replace(/^https?:\/\//, '')} />
        {props.note ? ` ${props.note}` : '.'}
      </div>
      <div class="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1">
        <span class="font-mono text-[19px] font-semibold tracking-[0.14em] text-ink select-all">{props.code}</span>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => void copy()}>
          <Show when={copied()} fallback={<Copy size={13} />}>
            <Check size={13} class="text-ok" />
          </Show>
          {copied() ? 'Copied' : 'Copy'}
        </Btn>
        <span class="tabular-nums">{left()}</span>
      </div>
      <Show when={error()}>
        <p class="mt-1 text-bad">{error()}</p>
      </Show>
    </div>
  )
}

export const code = 'font-mono text-[12px] whitespace-nowrap'

export const panelText = 'px-4 py-3 text-[12.5px] text-mute sm:pl-[var(--indent,1rem)]'

export function LinkBtn(props: { href: string; children: JSX.Element }) {
  return (
    <a
      href={props.href}
      class="inline-flex h-7 shrink-0 items-center justify-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[12.5px] font-medium whitespace-nowrap transition-colors duration-100 hover:border-faint max-md:h-10"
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
