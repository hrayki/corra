import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Check from 'lucide-solid/icons/check'
import Copy from '~glyph/copy-simple'
import { Show, createEffect, createSignal, onCleanup } from 'solid-js'
import { now } from '../lib/now'
import { Btn } from './controls'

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

export function SignInCode(props: { code: string; url: string; expires: number; note?: string; class?: string }) {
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
    <div class={`text-[12.5px] text-mute ${props.class ?? 'px-4 py-3 sm:pl-[var(--indent,1rem)]'}`}>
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
