import { For, Match, Show, Switch, createEffect, createSignal, onCleanup, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Check from 'lucide-solid/icons/check'
import Copy from 'lucide-solid/icons/copy'
import { hubConnected, state } from '../../lib/state'
import { chatgpt, updateSettings } from '../../lib/hub'
import { now } from '../../lib/now'
import { useAction } from '../../lib/action'
import type { AgentKind } from '../../proto/AgentKind'
import type { ChatgptSignIn } from '../../proto/ChatgptSignIn'
import type { HarnessInfo } from '../../proto/HarnessInfo'
import type { Reach } from '../../proto/Reach'
import type { SharedReach } from '../../proto/SharedReach'
import type { SharedAgentSettings } from '../../proto/SharedAgentSettings'
import type { SettingChange } from '../../proto/SettingChange'
import type { Tone } from '../../lib/status'
import { AgentIcon } from '../icons'
import { Btn, InlineConfirm, Toggle, inputClass } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { TextBox } from '../SetupFields'
import { ExtLink, FlashNote, KeyRow, code, hasSecret, useFlash } from './shared'
import { Skills } from './Skills'
import { Threads } from './Threads'

const NONE: SharedAgentSettings = {
  rules: '',
  skills: [],
  git_name: '',
  git_email: '',
  memory: false,
  attribution: false,
  telemetry: false,
}

function shared(): SharedAgentSettings {
  return state.settings?.agents ?? NONE
}

function names(list: string[]): string {
  return list.length < 2 ? (list[0] ?? '') : `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}`
}

function reaching(key: keyof SharedReach, reach: Reach): { text: string; one: boolean } | undefined {
  const found = state.harnesses.filter((h: HarnessInfo) => h.shared[key] === reach).map((h) => h.name)
  return found.length ? { text: names(found), one: found.length === 1 } : undefined
}

function notes(parts: (string | undefined)[]): string | undefined {
  const kept = parts.filter((p): p is string => !!p)
  return kept.length ? kept.join(' ') : undefined
}

const AGENT_ROWS: Record<AgentKind, () => JSX.Element> = {
  claude: ClaudeAgent,
  antigravity: AntigravityAgent,
  codex: CodexAgent,
  opencode: OpencodeAgent,
}

function AgentSignIns() {
  const kinds = () => {
    const known = state.harnesses.map((h) => h.kind).filter((k) => k in AGENT_ROWS)
    return known.length ? known : (Object.keys(AGENT_ROWS) as AgentKind[])
  }
  return (
    <For each={kinds()}>
      {(kind) => {
        const Row = AGENT_ROWS[kind]
        return <Row />
      }}
    </For>
  )
}

export function AgentsPage() {
  return (
    <Page
      title="Agents"
      subtitle="What every agent gets in Corra's threads. Skills reach a paired computer only while it applies Corra's setup."
    >
      <Section title="Sign-in">
        <Card>
          <AgentSignIns />
        </Card>
      </Section>
      <Rules />
      <Skills />
      <GitIdentity />
      <Switches />
      <Threads />
    </Page>
  )
}

function Rules() {
  const { run, busy, error } = useAction()
  const flash = useFlash()
  const save = async (text: string) => {
    const ok = await run(() => updateSettings({ agent_rules: text }))
    if (ok) flash.flash()
    return ok
  }
  return (
    <Section title="Rules" hint="Every agent reads these in every project, before the project's own.">
      <TextBox
        label="Shared rules"
        mono
        rows={8}
        scope="settings:agents:rules"
        value={shared().rules}
        placeholder="# Working with me"
        busy={busy()}
        onSave={save}
      />
      <div class="flex flex-wrap items-center gap-x-3">
        <FlashNote show={flash.on()} />
        <Problem text={error()} />
      </div>
    </Section>
  )
}

function GitIdentity() {
  const [name, setName] = createSignal<string | null>(null)
  const [email, setEmail] = createSignal<string | null>(null)
  const { run, busy, error } = useAction()
  const flash = useFlash()
  const shownName = () => name() ?? shared().git_name
  const shownEmail = () => email() ?? shared().git_email
  const dirty = () => shownName() !== shared().git_name || shownEmail() !== shared().git_email
  const save = async () => {
    const ok = await run(async () => {
      await updateSettings({ git_identity: { name: shownName().trim(), email: shownEmail().trim() } })
      setName(null)
      setEmail(null)
    })
    if (ok) flash.flash()
  }
  return (
    <Section title="Git identity" hint="On the agents' commits. Empty leaves it to each machine.">
      <Card>
        <div class="grid grid-cols-1 gap-2 px-4 py-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]">
          <input
            data-ui="input"
            class={`${inputClass} max-md:h-10`}
            aria-label="Name"
            placeholder="Name"
            autocomplete="name"
            value={shownName()}
            onInput={(e) => setName(e.currentTarget.value)}
          />
          <input
            data-ui="input"
            class={`${inputClass} max-md:h-10`}
            aria-label="Email"
            type="email"
            placeholder="Email"
            autocomplete="email"
            spellcheck={false}
            value={shownEmail()}
            onInput={(e) => setEmail(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && dirty() && void save()}
          />
          <div class="flex items-center gap-2">
            <Btn small kind="primary" class="max-md:h-10" disabled={!dirty() || busy()} onClick={() => void save()}>
              Save
            </Btn>
            <FlashNote show={flash.on()} />
            <Show when={dirty()}>
              <Btn
                small
                kind="ghost"
                class="max-md:h-10"
                disabled={busy()}
                onClick={() => {
                  setName(null)
                  setEmail(null)
                }}
              >
                Discard
              </Btn>
            </Show>
          </div>
        </div>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function SettingSwitch(props: {
  title: string
  detail: string
  note?: string
  on: boolean
  busy: boolean
  change: (on: boolean) => SettingChange
  run: (f: () => Promise<unknown>) => Promise<boolean>
}) {
  const flash = useFlash()
  const setOn = async (on: boolean) => {
    const ok = await props.run(() => updateSettings(props.change(on)))
    if (ok) flash.flash()
  }
  return (
    <Row
      wide
      title={props.title}
      detail={
        <>
          {props.detail}
          <Show when={props.note}>
            <span class="mt-0.5 block text-faint">{props.note}</span>
          </Show>
        </>
      }
    >
      <Toggle label={props.title} on={props.on} disabled={props.busy} onChange={(on) => void setOn(on)} />
      <FlashNote show={flash.on()} />
    </Row>
  )
}

function Switches() {
  const { run, busy, error } = useAction()
  const memory = () => {
    const none = reaching('memory', 'missing')
    return none ? `${none.text} ${none.one ? 'has' : 'have'} no memory.` : undefined
  }
  const attribution = () => {
    const none = reaching('attribution', 'missing')
    const account = reaching('attribution', 'account')
    return notes([
      none ? `${none.text} ${none.one ? 'adds' : 'add'} none.` : undefined,
      account ? `${account.text} ${account.one ? 'follows its' : 'follow their'} account's setting.` : undefined,
    ])
  }
  const telemetry = () => {
    const none = reaching('telemetry', 'missing')
    return none ? `${none.text} ${none.one ? 'sends' : 'send'} none.` : undefined
  }
  return (
    <Section title="Memory, attribution and telemetry">
      <Card>
        <SettingSwitch
          title="Agent memory"
          detail="Agents keep notes from one session for the next."
          note={memory()}
          on={shared().memory}
          busy={busy()}
          change={(on) => ({ agent_memory: on })}
          run={run}
        />
        <SettingSwitch
          title="AI attribution"
          detail="Agents credit themselves in commits and pull requests."
          note={attribution()}
          on={shared().attribution}
          busy={busy()}
          change={(on) => ({ ai_attribution: on })}
          run={run}
        />
        <SettingSwitch
          title="Telemetry"
          detail="Agents send usage and error reports to their makers."
          note={telemetry()}
          on={shared().telemetry}
          busy={busy()}
          change={(on) => ({ agent_telemetry: on })}
          run={run}
        />
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

const OPENCODE_KEYS: [string, string][] = [
  ['opencode.api_key', 'OpenCode'],
  ['anthropic.api_key', 'Anthropic'],
  ['openai.api_key', 'OpenAI'],
  ['gemini.api_key', 'Gemini'],
]

function AgentKeys(props: {
  agent: AgentKind
  title: string
  status: { tone: Tone; text: string }
  detail: JSX.Element
  children: JSX.Element
  startOpen?: boolean
  action?: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  createEffect(() => {
    if (props.startOpen) setOpen(true)
  })
  return (
    <>
      <Row
        wide
        icon={
          <IconBox>
            <AgentIcon agent={props.agent} size={16} />
          </IconBox>
        }
        title={
          <>
            {props.title}
            <Dot tone={props.status.tone} text={props.status.text} />
          </>
        }
        detail={props.detail}
      >
        {props.action}
        <Btn
          small
          kind={open() ? 'ghost' : 'plain'}
          class={`min-w-[4.5rem] ${open() ? 'bg-ink/5 text-ink' : ''}`}
          onClick={() => setOpen(!open())}
        >
          Keys
          <ChevronDown size={14} class="transition-transform duration-150" classList={{ 'rotate-180': open() }} />
        </Btn>
      </Row>
      <Show when={open()}>{props.children}</Show>
    </>
  )
}

function ClaudeAgent() {
  const status = (): { tone: Tone; text: string } =>
    hasSecret('claude.token')
      ? { tone: 'ok', text: 'Subscription' }
      : hasSecret('anthropic.api_key')
        ? { tone: 'ok', text: 'API key' }
        : { tone: 'off', text: 'Not set' }
  return (
    <AgentKeys
      agent="claude"
      title="Claude Code"
      status={status()}
      detail="Runs on your Claude plan with a subscription token, or with an Anthropic API key."
    >
      <KeyRow
        inset
        indent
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
        inset
        indent
        name="anthropic.api_key"
        label="Anthropic API key"
        hint={
          <>
            Pay-as-you-go alternative from <ExtLink href="https://console.anthropic.com/settings/keys" label="Anthropic Console" />.
            OpenCode uses it too.
          </>
        }
      />
    </AgentKeys>
  )
}

function AntigravityAgent() {
  return (
    <AgentKeys
      agent="antigravity"
      title="Antigravity"
      status={hasSecret('gemini.api_key') ? { tone: 'ok', text: 'API key' } : { tone: 'off', text: 'Google sign-in' }}
      detail="Runs on your Google account, signed in once on each machine from a thread, or with a Gemini API key."
    >
      <KeyRow
        inset
        indent
        name="gemini.api_key"
        label="Gemini API key"
        hint={
          <>
            From <ExtLink href="https://aistudio.google.com/apikey" label="Google AI Studio" />. Used instead of each machine's Google
            sign-in. OpenCode uses it too.
          </>
        }
      />
    </AgentKeys>
  )
}

type Waiting = Extract<ChatgptSignIn, { state: 'waiting' }>

function planName(plan: string | undefined): string | undefined {
  if (!plan) return undefined
  const known: Record<string, string> = {
    plus: 'Plus',
    pro: 'Pro',
    team: 'Team',
    business: 'Business',
    enterprise: 'Enterprise',
    free: 'Free',
    go: 'Go',
  }
  const key = plan.toLowerCase()
  return known[key] ?? `${key.charAt(0).toUpperCase()}${key.slice(1)}`
}

function codexStatus(a: ChatgptSignIn | null, key: boolean): { tone: Tone; text: string } {
  if (a?.state === 'signed_in') return { tone: 'ok', text: planName(a.plan) ?? 'ChatGPT plan' }
  if (a?.state === 'waiting') return { tone: 'accent', text: 'Waiting for ChatGPT' }
  if (a?.state === 'ended') return { tone: 'warn', text: 'Sign-in ended' }
  if (key) return { tone: 'ok', text: 'API key' }
  return { tone: 'off', text: 'Not set' }
}

function CodexAgent() {
  const { run, busy, error } = useAction()
  createEffect(() => {
    if (hubConnected()) void run(() => chatgpt('chatgpt_auth'))
  })
  const unset = () => state.chatgpt?.state === 'signed_out' && !hasSecret('openai.api_key') && !hasSecret('codex.access_token')
  const act = (op: Parameters<typeof chatgpt>[0]) => run(() => chatgpt(op))
  const signInError = () => error() || (state.chatgpt && state.chatgpt.state !== 'signed_in' ? (state.chatgpt.error ?? '') : '')
  return (
    <>
      <AgentKeys
        agent="codex"
        title="Codex"
        status={codexStatus(state.chatgpt, hasSecret('openai.api_key') || hasSecret('codex.access_token'))}
        detail="Runs on your ChatGPT plan, or with an OpenAI API key."
        startOpen={state.chatgpt?.state === 'waiting'}
        action={
          <Show when={unset()}>
            <Btn small kind="primary" disabled={busy() || !hubConnected()} onClick={() => void act('chatgpt_sign_in')}>
              Continue with ChatGPT
            </Btn>
          </Show>
        }
      >
        <ChatgptRow act={act} busy={busy} />
        <KeyRow
          inset
          indent
          name="codex.access_token"
          label="Codex access token"
          hint="Used when ChatGPT isn't signed in, before an OpenAI API key."
        />
        <KeyRow
          inset
          indent
          name="openai.api_key"
          label="OpenAI API key"
          hint={
            <>
              From the <ExtLink href="https://platform.openai.com/api-keys" label="OpenAI Platform" />. Used when ChatGPT and a Codex access
              token aren't set. OpenCode uses it too.
            </>
          }
        />
      </AgentKeys>
      <Show when={signInError()}>
        <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[60px]">{signInError()}</p>
      </Show>
    </>
  )
}

function ChatgptRow(props: { act: (op: Parameters<typeof chatgpt>[0]) => Promise<boolean>; busy: () => boolean }) {
  const [copied, setCopied] = createSignal(false)
  const [copyError, setCopyError] = createSignal('')
  const auth = () => state.chatgpt
  let copyTimer: ReturnType<typeof setTimeout> | undefined
  const stopCopyTimer = () => {
    clearTimeout(copyTimer)
    copyTimer = undefined
  }
  onCleanup(stopCopyTimer)
  let lastCode = ''
  createEffect(() => {
    const a = auth()
    const currentCode = a?.state === 'waiting' ? a.code : ''
    if (currentCode !== lastCode) {
      lastCode = currentCode
      stopCopyTimer()
      setCopied(false)
    }
  })
  const copy = async (value: string) => {
    stopCopyTimer()
    try {
      await navigator.clipboard.writeText(value)
      setCopyError('')
      setCopied(true)
      copyTimer = setTimeout(() => setCopied(false), 2000)
    } catch {
      setCopyError("Couldn't copy the code. Type it on ChatGPT instead.")
    }
  }
  const shownError = () => copyError()
  const act = (op: Parameters<typeof chatgpt>[0]) => props.act(op)
  const busy = () => props.busy()
  const detail = (): JSX.Element => {
    const a = auth()
    switch (a?.state) {
      case 'signed_in': {
        const plan = planName(a.plan)
        return (
          <>
            {a.email}
            <Show when={plan}>{(p) => <> · {p()} plan</>}</Show> · Every machine uses this sign-in.{' '}
            <ExtLink href="https://chatgpt.com/settings/usage" label="Manage usage" />
          </>
        )
      }
      case 'ended':
        return `The sign-in as ${a.email} ended. Continue with ChatGPT to use your plan again.`
      default:
        return 'One sign-in for every machine, used before an API key.'
    }
  }
  const dot = (): { tone: Tone; text: string } => {
    const a = auth()
    switch (a?.state) {
      case 'signed_in':
        return { tone: 'ok', text: 'Signed in' }
      case 'ended':
        return { tone: 'warn', text: 'Ended' }
      case 'waiting':
        return { tone: 'accent', text: 'Waiting' }
      default:
        return { tone: 'off', text: 'Not signed in' }
    }
  }
  return (
    <>
      <Row inset indent title="ChatGPT plan" detail={detail()}>
        <Dot tone={dot().tone} text={dot().text} />
        <Switch>
          <Match when={auth()?.state === 'signed_in'}>
            <InlineConfirm
              label="Sign out"
              confirmLabel="Sign out"
              danger
              kind="plain"
              class="min-w-[4.5rem]"
              detail="Every machine loses this ChatGPT sign-in. Threads can use a Codex access token or an OpenAI API key instead."
              onConfirm={() => act('chatgpt_sign_out')}
            />
          </Match>
          <Match when={auth()?.state === 'ended'}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act('chatgpt_sign_out')}>
              Sign out
            </Btn>
            <Btn small kind="primary" disabled={busy()} onClick={() => void act('chatgpt_sign_in')}>
              Continue with ChatGPT
            </Btn>
          </Match>
          <Match when={auth()?.state === 'waiting'}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act('chatgpt_cancel_sign_in')}>
              Cancel
            </Btn>
          </Match>
          <Match when={true}>
            <Btn small kind="primary" disabled={busy() || !hubConnected()} onClick={() => void act('chatgpt_sign_in')}>
              Continue with ChatGPT
            </Btn>
          </Match>
        </Switch>
      </Row>
      <Show when={auth()?.state === 'waiting' && (auth() as Waiting)}>
        {(w) => (
          <div class="flex flex-wrap items-center gap-x-4 gap-y-2 bg-panel px-4 py-3 sm:pl-[60px]">
            <div class="min-w-0 flex-1 basis-56">
              <div class="text-[12.5px] text-mute">
                Enter this code at <ExtLink href={w().url} label={w().url.replace(/^https?:\/\//, '')} /> and approve Corra. Corra finishes
                on its own — nothing to paste back.
              </div>
              <div class="mt-1 flex items-center gap-2">
                <span class="font-mono text-[19px] font-semibold tracking-[0.14em] select-all">{w().code}</span>
                <Btn small kind="ghost" onClick={() => void copy(w().code)}>
                  <Show when={copied()} fallback={<Copy size={13} />}>
                    <Check size={13} class="text-ok" />
                  </Show>
                  {copied() ? 'Copied' : 'Copy'}
                </Btn>
              </div>
            </div>
            <div class="flex flex-col gap-0.5 text-[12.5px] text-mute tabular-nums">
              <span>Waiting for ChatGPT…</span>
              <span>{expiresIn(w().expires_at - now())}</span>
            </div>
          </div>
        )}
      </Show>
      <Show when={shownError()}>{(e) => <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[60px]">{e()}</p>}</Show>
    </>
  )
}

function expiresIn(ms: number): string {
  if (ms <= 0) return 'Code expired. Cancel and start again.'
  return `Code expires in ${Math.ceil(ms / 60000)} min`
}

function OpencodeAgent() {
  const status = (): { tone: Tone; text: string } => {
    const named = OPENCODE_KEYS.filter(([k]) => hasSecret(k)).map(([, label]) => label)
    return named.length ? { tone: 'ok', text: named.join(', ') } : { tone: 'off', text: 'Free models' }
  }
  return (
    <AgentKeys
      agent="opencode"
      title="OpenCode"
      status={status()}
      detail="Runs OpenCode's free models, or with an OpenCode API key and the Anthropic, OpenAI and Gemini keys here."
    >
      <KeyRow
        inset
        indent
        name="opencode.api_key"
        label="OpenCode API key"
        hint={
          <>
            For OpenCode Go and Zen, from <ExtLink href="https://opencode.ai/auth" label="OpenCode" />.
          </>
        }
      />
    </AgentKeys>
  )
}
