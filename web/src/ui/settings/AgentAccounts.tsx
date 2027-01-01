import { For, Match, Show, Switch, createEffect, createSignal, on, type JSX } from 'solid-js'
import { hubConnected, state } from '../../lib/state'
import { PLANS, plan } from '../../lib/hub'
import { useAction } from '../../lib/action'
import type { AgentKind } from '../../proto/AgentKind'
import type { PlanSignIn } from '../../proto/PlanSignIn'
import type { Tone } from '../../lib/status'
import { AgentIcon } from '../icons'
import { Btn, InlineConfirm } from '../controls'
import { Fold, Row } from '../kit'
import { Dot } from '../status'
import { MoreAccounts } from './MoreAccounts'
import { ExtLink, SignInCode } from '../SignInCode'
import { CHECKING, KeyRow, code, counted, hasSecret, panelText, secretsKnown } from './shared'

type Standing = { tone: Tone; text: string }

const ACCOUNTS: Record<AgentKind, () => JSX.Element> = {
  claude: Claude,
  codex: Codex,
  opencode: Opencode,
  antigravity: Antigravity,
  grok: Grok,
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
  problem?: string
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
      action={open() ? undefined : props.action}
      problem={open() ? undefined : props.problem}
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

const CHATGPT_PLANS: Record<string, string> = {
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
  return `ChatGPT ${CHATGPT_PLANS[key] ?? `${key.charAt(0).toUpperCase()}${key.slice(1)}`}`
}

function codexStanding(a: PlanSignIn | undefined): Standing {
  const plan = planStanding('codex', a, planName(a?.state === 'signed_in' ? a.plan : undefined))
  if (plan) return plan
  if (hasSecret('codex.access_token')) return { tone: 'ok', text: 'Codex access token' }
  if (hasSecret('openai.api_key')) return { tone: 'ok', text: 'OpenAI API key' }
  return { tone: 'off', text: 'Not signed in' }
}

function planStanding(agent: AgentKind, a: PlanSignIn | undefined, named: string): Standing | undefined {
  if (a?.state === 'signed_in') return { tone: 'ok', text: named }
  if (a?.state === 'waiting') return { tone: 'accent', text: `Waiting for ${PLANS[agent]}` }
  if (a?.state === 'ended') return { tone: 'warn', text: `${PLANS[agent]} sign-in ended` }
}

type Waiting = Extract<PlanSignIn, { state: 'waiting' }>

function usePlan(agent: AgentKind, keys: string[]) {
  const { run, busy, error } = useAction()
  createEffect(on(hubConnected, (up) => up && void run(() => plan('plan_auth', agent))))
  const auth = () => state.plans[agent]
  const act = (op: Parameters<typeof plan>[0]) => run(() => plan(op, agent))
  const problem = () => {
    const a = auth()
    return error() || (a && a.state !== 'signed_in' ? (a.error ?? '') : '')
  }
  const signIn = () => (
    <Btn small kind="primary" class="max-md:h-10" disabled={busy() || !hubConnected()} onClick={() => void act('plan_sign_in')}>
      {auth()?.state === 'ended' ? 'Sign in again' : 'Sign in'}
    </Btn>
  )
  const unset = () => auth()?.state === 'signed_out' && !keys.some(hasSecret)
  const action = () => <Show when={unset() || auth()?.state === 'ended'}>{signIn()}</Show>
  return { auth, act, busy, problem, signIn, action, waiting: () => auth()?.state === 'waiting' }
}

function PlanRow(props: { agent: AgentKind; plan: ReturnType<typeof usePlan>; usage: string; losing: string }) {
  const p = props.plan
  const name = () => PLANS[props.agent]
  const about = () => {
    const a = p.auth()
    if (a?.state === 'signed_in') return `${a.email}. Used before a key.`
    if (a?.state === 'ended') return `The sign-in as ${a.email} ended. Sign in again to use your plan.`
    return 'One sign-in on the hub, used before a key.'
  }
  return (
    <>
      <Row
        indent
        title={`${name()} plan`}
        detail={
          <>
            {about()}
            <Show when={p.auth()?.state === 'signed_in'}>
              {' '}
              <ExtLink href={props.usage} label="Manage usage" />
            </Show>
            <Show when={p.problem()}>
              <p role="alert" class="mt-0.5 text-bad">
                {p.problem()}
              </p>
            </Show>
          </>
        }
      >
        <Switch fallback={p.signIn()}>
          <Match when={p.auth()?.state === 'signed_in'}>
            <InlineConfirm
              label="Sign out"
              confirmLabel="Sign out"
              danger
              kind="plain"
              class="min-w-[4.5rem] max-md:h-10"
              detail={`Agents lose this ${name()} sign-in. ${props.losing}`}
              onConfirm={() => p.act('plan_sign_out')}
            />
          </Match>
          <Match when={p.auth()?.state === 'ended'}>
            <Btn small kind="ghost" class="max-md:h-10" disabled={p.busy()} onClick={() => void p.act('plan_sign_out')}>
              Sign out
            </Btn>
            {p.signIn()}
          </Match>
          <Match when={p.waiting()}>
            <Btn small kind="ghost" class="max-md:h-10" disabled={p.busy()} onClick={() => void p.act('plan_cancel_sign_in')}>
              Cancel
            </Btn>
          </Match>
        </Switch>
      </Row>
      <Show when={p.waiting() && (p.auth() as Waiting)}>
        {(w) => <SignInCode code={w().code} url={w().url} expires={w().expires_at} note="and approve. It finishes on its own." />}
      </Show>
    </>
  )
}

function Codex() {
  const signIn = usePlan('codex', ['openai.api_key', 'codex.access_token'])
  return (
    <Account
      agent="codex"
      name="Codex"
      standing={codexStanding(signIn.auth())}
      about="Runs on your ChatGPT plan, or with an OpenAI API key."
      needsYou={signIn.waiting()}
      problem={signIn.problem()}
      action={signIn.action()}
    >
      <PlanRow
        agent="codex"
        plan={signIn}
        usage="https://chatgpt.com/settings/usage"
        losing="Threads can use a Codex access token or an OpenAI API key instead."
      />
      <KeyRow
        name="codex.access_token"
        label="Codex access token"
        hint={
          <>
            For ChatGPT Business and Enterprise, made as{' '}
            <ExtLink href="https://learn.chatgpt.com/docs/enterprise/access-tokens" label="OpenAI's guide" /> shows. Used when the ChatGPT
            plan isn't signed in.
          </>
        }
      />
      <KeyRow
        name="openai.api_key"
        label="OpenAI API key"
        hint={
          <>
            From the <ExtLink href="https://platform.openai.com/api-keys" label="OpenAI Platform" />. Used when neither of these is set.
            OpenCode uses it too.
          </>
        }
      />
    </Account>
  )
}

function Grok() {
  const signIn = usePlan('grok', ['xai.api_key'])
  const standing = (): Standing =>
    planStanding('grok', signIn.auth(), 'Grok plan') ??
    (hasSecret('xai.api_key') ? { tone: 'ok', text: 'xAI API key' } : { tone: 'off', text: 'Not signed in' })
  return (
    <Account
      agent="grok"
      name="Grok Build"
      standing={standing()}
      about="Runs on your Grok plan, or with an xAI API key."
      needsYou={signIn.waiting()}
      problem={signIn.problem()}
      action={signIn.action()}
    >
      <PlanRow agent="grok" plan={signIn} usage="https://grok.com/?_s=usage" losing="Threads can use an xAI API key instead." />
      <KeyRow
        name="xai.api_key"
        label="xAI API key"
        hint={
          <>
            From the <ExtLink href="https://console.x.ai" label="xAI console" />, billed by use. Used only without a Grok sign-in.
          </>
        }
      />
    </Account>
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
