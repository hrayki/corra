import { Match, Show, Switch, createSignal, onMount } from 'solid-js'
import { hubOrigin, pairDevice, signInWithKey } from '../lib/auth'
import { desktop } from '../lib/bridge'
import { localConnected } from '../lib/state'
import { Btn, inputClass } from './controls'
import { goUp, route } from '../lib/nav'
import { useAction } from '../lib/action'

function codeFromHash() {
  const r = route()
  return r.kind === 'pair' ? r.code : ''
}

export function Gate(props: { onDone: () => void; onOffline?: () => void; onChangeHub?: () => void }) {
  const [mode, setMode] = createSignal<'key' | 'pair'>(codeFromHash() ? 'pair' : 'key')
  const [key, setKey] = createSignal('')
  const [code, setCode] = createSignal(codeFromHash())
  const act = useAction()
  const busy = act.busy
  const error = act.error
  const run = (f: () => Promise<unknown>) => () =>
    act.run(async () => {
      await f()
      if (route().kind === 'pair') goUp({ kind: 'home' })
      props.onDone()
    })
  const pair = run(() => pairDevice(code()))
  const signIn = run(() => signInWithKey(key()))
  onMount(() => {
    if (codeFromHash()) void pair()
  })
  return (
    <div data-safe class="flex h-full items-center justify-center bg-bg p-6 text-ink">
      <div class="w-full max-w-sm">
        <div class="mb-6 flex items-center justify-between">
          <div class="flex items-center gap-2.5">
            <img src="/favicon.svg" alt="" class="size-7" />
            <span class="text-[16px] font-semibold tracking-tight">Corra</span>
          </div>
          <Show when={desktop() && props.onChangeHub}>
            <button
              data-ui="button"
              type="button"
              class="text-[12.5px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
              onClick={() => props.onChangeHub?.()}
            >
              Change hub
            </button>
          </Show>
        </div>
        <Show when={desktop() && hubOrigin()}>
          <p class="mb-3 truncate font-mono text-[12px] text-faint">{hubOrigin()}</p>
        </Show>
        <Switch>
          <Match when={mode() === 'key'}>
            <h1 class="text-[20px] font-semibold tracking-tight">Sign in</h1>
            <p class="mt-1.5 text-[13.5px] text-mute">With the hub's key: CORRA_ACCESS_KEY, or the file access-key in its data folder.</p>
            <form
              class="mt-5"
              onSubmit={(e) => {
                e.preventDefault()
                if (key().trim()) void signIn()
              }}
            >
              <input data-ui="input" type="text" name="username" autocomplete="username" value="corra" class="hidden" readOnly />
              <input
                data-ui="input"
                type="password"
                name="password"
                autocomplete="current-password"
                class={`${inputClass} h-10 w-full font-mono`}
                aria-label="The hub's key"
                placeholder="The hub's key"
                autofocus
                value={key()}
                onInput={(e) => setKey(e.currentTarget.value)}
              />
              <div class="mt-3 flex flex-wrap items-center gap-3">
                <Btn kind="primary" type="submit" disabled={busy() || !key().trim()}>
                  Sign in
                </Btn>
                <button
                  data-ui="button"
                  type="button"
                  class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
                  onClick={() => setMode('pair')}
                >
                  Use a pairing code
                </button>
              </div>
            </form>
          </Match>
          <Match when={mode() === 'pair'}>
            <h1 class="text-[20px] font-semibold tracking-tight">Pair this device</h1>
            <p class="mt-1.5 text-[13.5px] text-mute">
              On a device that's signed in, open Settings › Hub and press Add a device. Scan its QR code, or type the code here.
            </p>
            <input
              data-ui="input"
              class={`${inputClass} mt-5 h-10 w-full font-mono tracking-[0.3em] uppercase`}
              aria-label="Pairing code"
              placeholder="ABCD2345"
              autocapitalize="characters"
              spellcheck={false}
              value={code()}
              onInput={(e) => setCode(e.currentTarget.value)}
              onKeyDown={(e) => e.key === 'Enter' && code().trim().length >= 8 && void pair()}
            />
            <div class="mt-3 flex flex-wrap items-center gap-3">
              <Btn kind="primary" disabled={busy() || code().trim().length < 8} onClick={pair}>
                Pair
              </Btn>
              <button
                data-ui="button"
                class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
                onClick={() => setMode('key')}
              >
                Use the hub's key
              </button>
            </div>
          </Match>
        </Switch>
        <Show when={error()}>
          <p class="mt-3 text-[13px] text-bad">{error()}</p>
        </Show>
        <Show when={localConnected() && props.onOffline}>
          <div class="mt-6 border-t border-line pt-4">
            <button
              data-ui="button"
              type="button"
              class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
              onClick={() => props.onOffline?.()}
            >
              Use this computer offline
            </button>
          </div>
        </Show>
      </div>
    </div>
  )
}
