import { For, Show, createMemo, createSignal } from 'solid-js'
import { call } from '../../lib/transport'
import { hubConnected, state } from '../../lib/state'
import { PLANS } from '../../lib/hub'
import { useAction } from '../../lib/action'
import type { AgentAccount } from '../../proto/AgentAccount'
import type { AgentKind } from '../../proto/AgentKind'
import type { PlanSignIn } from '../../proto/PlanSignIn'
import type { Tone } from '../../lib/status'
import { Btn, InlineConfirm, inputClass, takesFocus } from '../controls'
import { Row } from '../kit'
import { Dot } from '../status'
import { SignInCode } from '../SignInCode'

type Login = { key: string; name: string; paste?: string }

const LOGINS: Record<AgentKind, Login[]> = {
  claude: [
    { key: 'claude.token', name: 'Subscription', paste: 'Token from claude setup-token' },
    { key: 'anthropic.api_key', name: 'API key', paste: 'Anthropic API key' },
  ],
  codex: [
    { key: 'codex.chatgpt', name: 'ChatGPT plan' },
    { key: 'openai.api_key', name: 'API key', paste: 'OpenAI API key' },
  ],
  opencode: [{ key: 'opencode.api_key', name: 'API key', paste: 'OpenCode API key' }],
  antigravity: [{ key: 'gemini.api_key', name: 'API key', paste: 'Gemini API key' }],
  grok: [
    { key: 'grok.plan', name: 'Grok plan' },
    { key: 'xai.api_key', name: 'API key', paste: 'xAI API key' },
  ],
}

const loginOf = (a: AgentAccount) => LOGINS[a.agent].find((l) => l.key === a.key)

function standing(a: AgentAccount): { tone: Tone; text: string } {
  const s = a.sign_in
  if (s?.state === 'waiting') return { tone: 'accent', text: `Waiting for ${PLANS[a.agent]}` }
  if (s?.state === 'ended') return { tone: 'warn', text: 'Sign-in ended' }
  if (s?.state === 'signed_in') return { tone: 'ok', text: s.email }
  return a.ready ? { tone: 'ok', text: loginOf(a)?.name ?? 'Saved' } : { tone: 'off', text: 'Not signed in' }
}

const field = `${inputClass} min-w-40 flex-1 max-md:h-10`
const formRow = 'flex flex-wrap items-center gap-2 px-4 py-3 sm:pl-[var(--indent,1rem)]'
const problem = 'px-4 pb-3 text-[12.5px] text-bad sm:pl-[var(--indent,1rem)]'

export function MoreAccounts(props: { agent: AgentKind }) {
  const mine = createMemo(() => state.accounts.filter((a) => a.agent === props.agent).map((a) => a.id))
  const [adding, setAdding] = createSignal(false)
  return (
    <>
      <For each={mine()}>{(id) => <Show when={state.accounts.find((a) => a.id === id)}>{(a) => <OneAccount account={a()} />}</Show>}</For>
      <Row indent title="Another account" detail="Pick it in the model menu, in new threads and in ones you already have.">
        <Btn small kind={adding() ? 'ghost' : 'plain'} class="min-w-[4.5rem] max-md:h-10" onClick={() => setAdding(!adding())}>
          {adding() ? 'Cancel' : 'Add'}
        </Btn>
      </Row>
      <Show when={adding()}>
        <AddAccount agent={props.agent} done={() => setAdding(false)} />
      </Show>
    </>
  )
}

function AddAccount(props: { agent: AgentKind; done: () => void }) {
  const [name, setName] = createSignal('')
  const [value, setValue] = createSignal('')
  const [login, setLogin] = createSignal(LOGINS[props.agent][0])
  const { run, busy, error } = useAction()
  const ready = () => !!name().trim() && (!login().paste || !!value().trim()) && !busy()
  const add = async () => {
    if (!ready()) return
    const ok = await run(() =>
      call({
        op: 'add_account',
        agent: props.agent,
        name: name().trim(),
        key: login().key,
        value: login().paste ? value().trim() : undefined,
      }),
    )
    if (ok) props.done()
  }
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        void add()
      }}
    >
      <div class={formRow}>
        <input
          data-ui="input"
          class={field}
          ref={takesFocus}
          autocomplete="off"
          aria-label="Account name"
          placeholder="Name, like Work"
          maxLength={40}
          value={name()}
          onInput={(e) => setName(e.currentTarget.value)}
        />
        <Show when={LOGINS[props.agent].length > 1}>
          <select
            data-ui="input"
            class={`${inputClass} max-md:h-10`}
            aria-label="Signs in with"
            onChange={(e) => setLogin(LOGINS[props.agent][e.currentTarget.selectedIndex])}
          >
            <For each={LOGINS[props.agent]}>{(l) => <option selected={l === login()}>{l.name}</option>}</For>
          </select>
        </Show>
        <Show when={login().paste}>
          {(hint) => (
            <input
              data-ui="input"
              class={field}
              type="password"
              autocomplete="off"
              aria-label={hint()}
              placeholder={hint()}
              value={value()}
              onInput={(e) => setValue(e.currentTarget.value)}
            />
          )}
        </Show>
        <Btn kind="primary" type="submit" class="max-md:h-10" disabled={!ready() || !hubConnected()}>
          {login().paste ? 'Save' : `Sign in with ${PLANS[props.agent]}`}
        </Btn>
      </div>
      <Show when={error()}>
        <p class={problem}>{error()}</p>
      </Show>
    </form>
  )
}

type Waiting = Extract<PlanSignIn, { state: 'waiting' }>

function OneAccount(props: { account: AgentAccount }) {
  const { run, busy, error } = useAction()
  const [replacing, setReplacing] = createSignal(false)
  const [value, setValue] = createSignal('')
  const paste = () => loginOf(props.account)?.paste
  const waiting = () => (props.account.sign_in?.state === 'waiting' ? (props.account.sign_in as Waiting) : undefined)
  const save = async () => {
    if (busy()) return
    const ok = await run(() => call({ op: 'change_account', account: props.account.id, value: value() }))
    if (!ok) return
    setValue('')
    setReplacing(false)
  }
  const why = () => error() || (props.account.sign_in && 'error' in props.account.sign_in ? props.account.sign_in.error : '')
  return (
    <div>
      <Row
        indent
        title={
          <>
            {props.account.name}
            <Dot tone={standing(props.account).tone} text={standing(props.account).text} />
          </>
        }
      >
        <Show
          when={paste()}
          fallback={
            <Show
              when={!waiting()}
              fallback={
                <Btn
                  small
                  kind="ghost"
                  class="max-md:h-10"
                  disabled={busy()}
                  onClick={() => void run(() => call({ op: 'sign_in_account', account: props.account.id, cancel: true }))}
                >
                  Cancel
                </Btn>
              }
            >
              <Show when={!props.account.ready}>
                <Btn
                  small
                  kind="primary"
                  class="max-md:h-10"
                  disabled={busy()}
                  onClick={() => void run(() => call({ op: 'sign_in_account', account: props.account.id }))}
                >
                  Sign in
                </Btn>
              </Show>
            </Show>
          }
        >
          <Btn
            small
            kind={replacing() ? 'ghost' : 'plain'}
            class="min-w-[4.5rem] max-md:h-10"
            onClick={() => (setValue(''), setReplacing(!replacing()))}
          >
            {replacing() ? 'Cancel' : 'Replace'}
          </Btn>
        </Show>
        <InlineConfirm
          label="Remove"
          confirmLabel="Remove account"
          danger
          kind="danger-ghost"
          class="max-md:h-10"
          detail={`Threads on ${props.account.name} stop until you pick another account for them.`}
          onConfirm={() => run(() => call({ op: 'remove_account', account: props.account.id }))}
        />
      </Row>
      <Show when={replacing()}>
        <div class={formRow}>
          <input
            data-ui="input"
            class={field}
            type="password"
            autocomplete="off"
            ref={takesFocus}
            aria-label={paste()}
            placeholder={paste()}
            value={value()}
            onInput={(e) => setValue(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && value() && void save()}
          />
          <Btn kind="primary" class="max-md:h-10" disabled={!value() || busy()} onClick={() => void save()}>
            Save
          </Btn>
        </div>
      </Show>
      <Show when={waiting()}>
        {(w) => <SignInCode code={w().code} url={w().url} expires={w().expires_at} note="and approve. It finishes on its own." />}
      </Show>
      <Show when={why()}>
        <p class={problem}>{why()}</p>
      </Show>
    </div>
  )
}
