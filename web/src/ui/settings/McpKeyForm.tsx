import { For, Match, Show, Switch, createSignal, onCleanup, untrack, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Check from 'lucide-solid/icons/check'
import Copy from '~glyph/copy-simple'
import type { Action } from '../../lib/action'
import { copyText } from '../../lib/clipboard'
import { hostOf } from '../../lib/mcp'
import { hubConnected } from '../../lib/state'
import type { McpFound } from '../../proto/McpFound'
import type { McpKey } from '../../proto/McpKey'
import type { McpNeeds } from '../../proto/McpNeeds'
import { Btn, inputClass, takesFocus } from '../controls'
import { ExtLink } from '../SignInCode'

export const field = `${inputClass} w-full max-md:h-10`
export const mono = `${field} font-mono text-[12.5px]`

export function Alert(props: { text: string }) {
  return (
    <Show when={props.text}>
      <p role="alert" class="mt-2 text-[12.5px] text-bad wrap-anywhere">
        {props.text}
      </p>
    </Show>
  )
}

export function KeyForm(props: {
  url: string
  found: McpFound
  start?: McpNeeds
  add?: boolean
  act: Action
  go: (key: McpKey, signIn?: boolean) => Promise<unknown>
  close: () => void
  children?: JSX.Element
}) {
  const [needs, setNeeds] = createSignal<McpNeeds>(untrack(() => props.start ?? props.found.needs))
  const [token, setToken] = createSignal('')
  const [header, setHeader] = createSignal<string>()
  const [app, setApp] = createSignal({ id: '', secret: '' })
  const host = () => hostOf(props.url)
  const ready = () => {
    if (needs() === 'token') return !!token().trim() && header()?.trim() !== ''
    return needs() !== 'client' || !!app().id.trim()
  }
  const key = (): McpKey => {
    const own = header()?.trim()
    switch (needs()) {
      case 'nothing':
        return { kind: 'none' }
      case 'token':
        return own ? { kind: 'header', name: own, value: token().trim() } : { kind: 'token', token: token().trim() }
      case 'sign_in':
        return { kind: 'browser' }
      case 'client':
        return { kind: 'browser', client: { id: app().id.trim(), secret: app().secret.trim() || undefined } }
    }
  }
  const ways = (): { to: McpNeeds; label: string }[] => {
    const { needs: named, can_sign_in } = props.found
    const own = named === 'client' || props.start === 'client'
    return [
      ...(named === 'nothing' ? [{ to: named, label: 'Use no sign-in' }] : []),
      ...(can_sign_in || named === 'sign_in' || own
        ? [{ to: own ? ('client' as const) : ('sign_in' as const), label: 'Sign in instead' }]
        : []),
      { to: 'token' as const, label: 'Use a token' },
    ].filter((way) => way.to !== needs())
  }
  const browser = () => needs() === 'sign_in' || needs() === 'client'
  const send = () => {
    if (ready()) void props.act.run(() => props.go(key(), browser()))
  }
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        send()
      }}
    >
      {props.children}
      <Switch>
        <Match when={needs() === 'nothing'}>
          <p class="mt-3 text-[13px]">{host()} works without signing in.</p>
        </Match>
        <Match when={needs() === 'token'}>
          <p class="mt-3 mb-1.5 text-[13px]">
            {props.add && props.found.needs === 'token' ? `${host()} needs a token.` : `Use a token you made at ${host()}.`}
          </p>
          <div class="grid gap-2" classList={{ 'sm:grid-cols-2': header() !== undefined }}>
            <Show when={header() !== undefined}>
              <input
                data-ui="input"
                ref={takesFocus}
                class={mono}
                aria-label="Header"
                placeholder="Header, like X-Api-Key"
                autocapitalize="off"
                spellcheck={false}
                value={header()}
                onInput={(e) => setHeader(e.currentTarget.value)}
              />
            </Show>
            <input
              data-ui="input"
              ref={takesFocus}
              class={field}
              type="password"
              autocomplete="off"
              aria-label="Token"
              placeholder="Paste it here"
              value={token()}
              onInput={(e) => setToken(e.currentTarget.value)}
            />
          </div>
        </Match>
        <Match when={needs() === 'sign_in'}>
          <p class="mt-3 text-[13px]">{host()} needs you to sign in.</p>
        </Match>
        <Match when={needs() === 'client'}>
          <p class="mt-3 text-[13px]">
            {host()} needs an app of your own first. Register one
            <Show when={/^https?:\/\//i.test(props.found.issuer ?? '') && props.found.issuer}>
              {(issuer) => (
                <>
                  {' '}
                  at <ExtLink href={issuer()} label={hostOf(issuer())} />
                </>
              )}
            </Show>{' '}
            with this return address:
          </p>
          <ReturnAddress text={props.found.back} />
          <div class="mt-2 grid gap-2 sm:grid-cols-2">
            <input
              data-ui="input"
              ref={takesFocus}
              class={mono}
              aria-label="Client ID"
              placeholder="Client ID"
              autocapitalize="off"
              autocomplete="off"
              spellcheck={false}
              value={app().id}
              onInput={(e) => setApp({ ...app(), id: e.currentTarget.value })}
            />
            <input
              data-ui="input"
              class={field}
              type="password"
              autocomplete="off"
              aria-label="Client secret"
              placeholder="Client secret, if it has one"
              value={app().secret}
              onInput={(e) => setApp({ ...app(), secret: e.currentTarget.value })}
            />
          </div>
        </Match>
      </Switch>
      <Alert text={props.act.error()} />
      <div class="mt-3 flex flex-wrap items-center gap-1">
        <Btn small kind="primary" type="submit" class="max-md:h-10" disabled={!ready() || props.act.busy() || !hubConnected()}>
          <Show when={browser()} fallback={props.act.busy() ? 'Checking…' : props.add ? 'Add' : 'Save'}>
            Sign in
            <ArrowUpRight size={13} />
          </Show>
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={props.close}>
          Cancel
        </Btn>
        <span class="ml-auto flex flex-wrap justify-end">
          <For each={ways()}>
            {(way) => (
              <Btn small kind="ghost" class="max-md:h-10" onClick={() => setNeeds(way.to)}>
                {way.label}
              </Btn>
            )}
          </For>
          <Show when={needs() === 'token'}>
            <Btn small kind="ghost" class="max-md:h-10" onClick={() => setHeader(header() === undefined ? '' : undefined)}>
              {header() === undefined ? 'Use another header' : 'Use the usual header'}
            </Btn>
          </Show>
        </span>
      </div>
    </form>
  )
}

function ReturnAddress(props: { text: string }) {
  const [copied, setCopied] = createSignal(false)
  let timer = 0
  onCleanup(() => window.clearTimeout(timer))
  const copy = async () => {
    if (!(await copyText(props.text))) return
    setCopied(true)
    window.clearTimeout(timer)
    timer = window.setTimeout(() => setCopied(false), 2000)
  }
  return (
    <div class="mt-1.5 flex items-center gap-1 rounded-lg bg-ink/[0.05] py-0.5 pr-0.5 pl-2.5">
      <span class="min-w-0 flex-1 font-mono text-[12px] wrap-anywhere select-all">{props.text}</span>
      <Btn small kind="ghost" class="max-md:h-10" onClick={() => void copy()}>
        <Show when={copied()} fallback={<Copy size={13} />}>
          <Check size={13} class="text-ok" />
        </Show>
        {copied() ? 'Copied' : 'Copy'}
      </Btn>
    </div>
  )
}
