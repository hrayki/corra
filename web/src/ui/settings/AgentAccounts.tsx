import { For, Match, Show, Switch, createEffect, createSignal, type JSX } from 'solid-js'
import { hubConnected, state } from '../../lib/state'
import { chatgpt } from '../../lib/hub'
import { useAction } from '../../lib/action'
import type { AgentKind } from '../../proto/AgentKind'
import type { ChatgptSignIn } from '../../proto/ChatgptSignIn'
import type { Tone } from '../../lib/status'
import { AgentIcon } from '../icons'
import { Btn, InlineConfirm } from '../controls'
import { Fold, Row } from '../kit'
import { Dot } from '../status'
import { MoreAccounts } from './MoreAccounts'
import { CHECKING, ExtLink, KeyRow, SignInCode, code, counted, hasSecret, panelText, secretsKnown } from './shared'

type Standing = { tone: Tone; text: string }

const ACCOUNTS: Record<AgentKind, () => JSX.Element> = {
  claude: Claude,
  codex: Codex,
  opencode: Opencode,
  antigravity: Antigravity,
}

export function AgentAccounts() {
  const kinds = () => {
    const known = state.harnesses.map((h) => h.kind).filter((k) => k in ACCOUNTS)
    return known.length ? known : (Object.keys(ACCOUNTS) as AgentKind[])
  }
  return (
    <For each={kinds()}>
      {(kind) => {
        const Account = ACCOUNTS[kind]
        return <Account />
      }}
    </For>
  )
}

function Account(props: {
  agent: AgentKind
  name: string
  standing: Standing
  about: string
  needsYou?: boolean
  action?: JSX.Element
  children: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  createEffect(() => {
    if (props.needsYou) setOpen(true)
  })
  return (
    <Fold
      icon={<AgentIcon agent={props.agent} size={17} />}
      name={props.name}
      detail={<Dot {...(props.standing.tone === 'off' && !secretsKnown() ? CHECKING : props.standing)} />}
      action={props.action}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <p class={panelText}>{props.about}</p>
      {props.children}
      <MoreAccounts agent={props.agent} />
    </Fold>
  )
}

function Claude() {
  const standing = (): Standing => {
    if (hasSecret('claude.token')) return { tone: 'ok', text: 'Claude subscription' }
    if (hasSecret('anthropic.api_key')) return { tone: 'ok', text: 'Anthropic API key' }
    return { tone: 'off', text: 'Not signed in' }
  }
  return (
    <Account
      agent="claude"
      name="Claude Code"
      standing={standing()}
      about="Runs on your Claude plan with a subscription token, or with an Anthropic API key."
    >
      <KeyRow
        name="claude.token"
        label="Subscription token"
        hint={
          <>
            Run <code class={code}>claude setup-token</code> on any computer with Claude Code, then paste the token here. Used before an API
            key.
          </>
        }
      />
      <KeyRow
        name="anthropic.api_key"
        label="Anthropic API key"
        hint={
          <>
            Pay-as-you-go alternative from <ExtLink href="https://console.anthropic.com/settings/keys" label="Anthropic Console" />.
            OpenCode uses it too.
          </>
        }
      />
    </Account>
  )
}

function Antigravity() {
  return (
    <Account
      agent="antigravity"
      name="Antigravity"
      standing={
        hasSecret('gemini.api_key') ? { tone: 'ok', text: 'Gemini API key' } : { tone: 'off', text: 'Google sign-in on each machine' }
      }
      about="Runs on your Google account, signed in once on each machine from a thread, or with a Gemini API key."
    >
      <KeyRow
        name="gemini.api_key"
        label="Gemini API key"
        hint={
          <>
            From <ExtLink href="https://aistudio.google.com/apikey" label="Google AI Studio" />. Used instead of each machine's Google
            sign-in. OpenCode uses it too.
          </>
        }
      />
    </Account>
  )
}

const PLANS: Record<string, string> = {
  plus: 'Plus',
  pro: 'Pro',
  team: 'Team',
  business: 'Business',
  enterprise: 'Enterprise',
  free: 'Free',
  go: 'Go',
}

function planName(plan: string | undefined): string {
  if (!plan) return 'ChatGPT plan'
  const key = plan.toLowerCase()
  return `ChatGPT ${PLANS[key] ?? `${key.charAt(0).toUpperCase()}${key.slice(1)}`}`
}

function codexStanding(a: ChatgptSignIn | null): Standing {
  if (a?.state === 'signed_in') return { tone: 'ok', text: planName(a.plan) }
  if (a?.state === 'waiting') return { tone: 'accent', text: 'Waiting for ChatGPT' }
  if (a?.state === 'ended') return { tone: 'warn', text: 'ChatGPT sign-in ended' }
  if (hasSecret('codex.access_token')) return { tone: 'ok', text: 'Codex access token' }
  if (hasSecret('openai.api_key')) return { tone: 'ok', text: 'OpenAI API key' }
  return { tone: 'off', text: 'Not signed in' }
}

type Waiting = Extract<ChatgptSignIn, { state: 'waiting' }>

function Codex() {
  const { run, busy, error } = useAction()
  createEffect(() => {
    if (hubConnected()) void run(() => chatgpt('chatgpt_auth'))
  })
  const auth = () => state.chatgpt
  const act = (op: Parameters<typeof chatgpt>[0]) => run(() => chatgpt(op))
  const unset = () => auth()?.state === 'signed_out' && !hasSecret('openai.api_key') && !hasSecret('codex.access_token')
  const problem = () => {
    const a = auth()
    return error() || (a && a.state !== 'signed_in' ? (a.error ?? '') : '')
  }
  const signIn = () => (
    <Btn
      small
      kind="primary"
      class="max-md:h-10"
      disabled={busy() || !hubConnected()}
      onClick={() => void act('chatgpt_sign_in')}
      title="Continue with ChatGPT"
    >
      Continue with ChatGPT
    </Btn>
  )
  const about = () => {
    const a = auth()
    if (a?.state === 'signed_in') return `${a.email}. Every machine uses this sign-in.`
    if (a?.state === 'ended') return `The sign-in as ${a.email} ended. Continue with ChatGPT to use your plan again.`
    return 'One sign-in for every machine, used before a key.'
  }
  return (
    <>
      <Account
        agent="codex"
        name="Codex"
        standing={codexStanding(auth())}
        about="Runs on your ChatGPT plan, or with an OpenAI API key."
        needsYou={auth()?.state === 'waiting'}
        action={
          <Show when={unset()}>
            <Btn small kind="primary" class="max-md:h-10" disabled={busy() || !hubConnected()} onClick={() => void act('chatgpt_sign_in')}>
              Sign in
            </Btn>
          </Show>
        }
      >
        <Row
          indent
          title="ChatGPT plan"
          detail={
            <>
              {about()}
              <Show when={auth()?.state === 'signed_in'}>
                {' '}
                <ExtLink href="https://chatgpt.com/settings/usage" label="Manage usage" />
              </Show>
            </>
          }
        >
          <Switch fallback={signIn()}>
            <Match when={auth()?.state === 'signed_in'}>
              <InlineConfirm
                label="Sign out"
                confirmLabel="Sign out"
                danger
                kind="plain"
                class="min-w-[4.5rem] max-md:h-10"
                detail="Every machine loses this ChatGPT sign-in. Threads can use a Codex access token or an OpenAI API key instead."
                onConfirm={() => act('chatgpt_sign_out')}
              />
            </Match>
            <Match when={auth()?.state === 'ended'}>
              <Btn small kind="ghost" class="max-md:h-10" disabled={busy()} onClick={() => void act('chatgpt_sign_out')}>
                Sign out
              </Btn>
              {signIn()}
            </Match>
            <Match when={auth()?.state === 'waiting'}>
              <Btn small kind="ghost" class="max-md:h-10" disabled={busy()} onClick={() => void act('chatgpt_cancel_sign_in')}>
                Cancel
              </Btn>
            </Match>
          </Switch>
        </Row>
        <Show when={auth()?.state === 'waiting' && (auth() as Waiting)}>
          {(w) => <SignInCode code={w().code} url={w().url} expires={w().expires_at} note="and approve Corra. It finishes on its own." />}
        </Show>
        <KeyRow name="codex.access_token" label="Codex access token" hint="Used when ChatGPT isn't signed in, before an OpenAI API key." />
        <KeyRow
          name="openai.api_key"
          label="OpenAI API key"
          hint={
            <>
              From the <ExtLink href="https://platform.openai.com/api-keys" label="OpenAI Platform" />. Used when ChatGPT and a Codex access
              token aren't set. OpenCode uses it too.
            </>
          }
        />
      </Account>
      <Show when={problem()}>
        <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[var(--indent,1rem)]">{problem()}</p>
      </Show>
    </>
  )
}

const OPENCODE_KEYS: [string, string][] = [
  ['opencode.api_key', 'OpenCode'],
  ['anthropic.api_key', 'Anthropic'],
  ['openai.api_key', 'OpenAI'],
  ['gemini.api_key', 'Gemini'],
]

function Opencode() {
  const standing = (): Standing => {
    const named = OPENCODE_KEYS.filter(([k]) => hasSecret(k)).map(([, label]) => label)
    if (!named.length) return { tone: 'off', text: 'Free models' }
    return { tone: 'ok', text: named.length === 1 ? `${named[0]} key` : counted(named.length, 'key') }
  }
  return (
    <Account
      agent="opencode"
      name="OpenCode"
      standing={standing()}
      about="Runs OpenCode's free models, or with an OpenCode API key and the Anthropic, OpenAI and Gemini keys here."
    >
      <KeyRow
        name="opencode.api_key"
        label="OpenCode API key"
        hint={
          <>
            For OpenCode Go and Zen, from <ExtLink href="https://opencode.ai/auth" label="OpenCode" />.
          </>
        }
      />
    </Account>
  )
}
