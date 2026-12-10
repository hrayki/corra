import { For, Match, Show, Switch, createEffect, createSignal, type JSX } from 'solid-js'
import Check from 'lucide-solid/icons/check'
import Copy from 'lucide-solid/icons/copy'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { providers } from '../../lib/catalog'
import { deleteEnv, envSecrets, saveEnv, usedBy } from '../../lib/envs'
import type { AgentKind } from '../../proto/AgentKind'
import type { EnvSecret } from '../../proto/EnvSecret'
import type { ProviderInfo } from '../../proto/ProviderInfo'
import { AgentIcon, ExaIcon, GitHubIcon, ProviderIcon } from '../icons'
import { Btn, inputClass } from '../controls'
import { AddRow, InlineConfirm } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { KeyRow, hasSecret, secretNames } from './shared'
import type { Tone } from '../../lib/status'
import { github } from '../../lib/hub'
import { state } from '../../lib/state'
import { now } from '../../lib/now'
import type { GithubSignIn } from '../../proto/GithubSignIn'
import { errorText, useAction } from '../../lib/action'

const KNOWN = new Set([
  'claude.token',
  'anthropic.api_key',
  'gemini.api_key',
  'openai.api_key',
  'codex.access_token',
  'opencode.api_key',
  'openrouter.api_key',
  'github.token',
  'exa.api_key',
])

const OPENCODE_KEYS: [string, string][] = [
  ['opencode.api_key', 'Zen'],
  ['openrouter.api_key', 'OpenRouter'],
  ['anthropic.api_key', 'Anthropic'],
  ['openai.api_key', 'OpenAI'],
  ['gemini.api_key', 'Gemini'],
]

const code = 'font-mono text-[12px] whitespace-nowrap'

function ExtLink(props: { href: string; label: string }) {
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

export function KeysPage() {
  const cloudProviders = () => providers().filter((p) => p.creates_machines && p.credentials.length > 0)
  const others = () =>
    (secretNames() ?? []).filter((n) => !KNOWN.has(n) && !providers().some((p) => p.credentials.some((c) => c.name === n)))
  return (
    <Page title="Keys">
      <Section title="Agents">
        <Card>
          <ClaudeAgent />
          <KeyRow
            name="gemini.api_key"
            label="Antigravity"
            savedText="API key"
            unsetText="Google sign-in"
            icon={
              <IconBox>
                <AgentIcon agent="antigravity" size={16} />
              </IconBox>
            }
            hint={
              <>
                Optional Gemini API key from <ExtLink href="https://aistudio.google.com/apikey" label="Google AI Studio" />. Without it,
                each machine signs in with Google. OpenCode uses it too.
              </>
            }
          />
          <CodexAgent />
          <OpencodeAgent />
        </Card>
      </Section>
      <Section title="Services">
        <Card>
          <GitHub />
          <KeyRow
            name="exa.api_key"
            label="Exa"
            icon={
              <IconBox>
                <ExaIcon size={15} />
              </IconBox>
            }
            hint={
              <>
                Optional. Gives every agent web search, page fetch and research tools. Key from{' '}
                <ExtLink href="https://dashboard.exa.ai/api-keys" label="Exa" />.
              </>
            }
          />
        </Card>
      </Section>
      <Show when={cloudProviders().length}>
        <Section title="Sandbox providers">
          <Card>
            <For each={cloudProviders()}>{(p) => <ProviderKeys p={p} />}</For>
          </Card>
        </Section>
      </Show>
      <EnvVars />
      <Show when={others().length}>
        <Section title="Other keys" hint="Saved earlier; nothing in corra reads them">
          <Card>
            <For each={others()}>{(n) => <KeyRow name={n} label={n} />}</For>
          </Card>
        </Section>
      </Show>
    </Page>
  )
}

const tokenHint = () => (
  <>
    Fine-grained token (Contents, Pull requests and Issues write; Actions and Checks read) from{' '}
    <ExtLink href="https://github.com/settings/personal-access-tokens/new" label="GitHub" />.
  </>
)

const githubIcon = () => (
  <IconBox>
    <GitHubIcon size={16} class="text-ink" />
  </IconBox>
)

function GitHub() {
  const [error, setError] = createSignal('')
  const [tokenOpen, setTokenOpen] = createSignal(false)
  const [copied, setCopied] = createSignal(false)
  createEffect(() => {
    if (state.conn === 'open') void github('github_auth').catch((e) => setError(errorText(e)))
  })
  const act = (op: Parameters<typeof github>[0]) => {
    setError('')
    return github(op).catch((e) => setError(errorText(e)))
  }
  const auth = () => state.github
  const hasToken = () => hasSecret('github.token')
  const copy = async (code: string) => {
    try {
      await navigator.clipboard.writeText(code)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      setError("Couldn't copy the code. Type it on GitHub instead.")
    }
  }
  const status = (): { tone: Tone; text: string } => {
    const a = auth()
    switch (a?.state) {
      case 'signed_in':
        return { tone: 'ok', text: `Signed in as ${a.login}` }
      case 'expired':
        return { tone: 'warn', text: 'Sign-in expired' }
      case 'waiting':
        return { tone: 'accent', text: 'Waiting for GitHub' }
      default:
        return hasToken() ? { tone: 'ok', text: 'Token' } : { tone: 'off', text: 'Not set' }
    }
  }
  const detail = () => {
    const a = auth()
    if (a?.state === 'expired')
      return hasToken()
        ? `Sign in again as ${a.login}. Until then the saved token is used.`
        : `Sign in again as ${a.login} to keep using repos, PRs and issues.`
    if (a?.state === 'signed_in') return 'Repos, PRs, issues and setup repo. Corra refreshes the sign-in on its own.'
    if (a?.state === 'waiting') return 'Repos, PRs, issues and setup repo.'
    return 'Repos, PRs, issues and setup repo. Sign in with GitHub, or add a token.'
  }
  return (
    <Show
      when={auth() && auth()!.state !== 'off'}
      fallback={
        <KeyRow name="github.token" label="GitHub" icon={githubIcon()} hint={<>Repos, PRs, issues and setup repo. {tokenHint()}</>} />
      }
    >
      <Row
        wide
        icon={githubIcon()}
        title={
          <>
            GitHub
            <Dot tone={status().tone} text={status().text} />
          </>
        }
        detail={detail()}
      >
        <Switch>
          <Match when={auth()?.state === 'signed_in'}>
            <InlineConfirm
              label="Disconnect"
              confirmLabel="Disconnect"
              danger
              kind="plain"
              class="min-w-[4.5rem]"
              onConfirm={() => act('github_sign_out')}
            />
          </Match>
          <Match when={auth()?.state === 'expired'}>
            <Btn small kind="ghost" onClick={() => void act('github_sign_out')}>
              Disconnect
            </Btn>
            <Btn small kind="primary" onClick={() => void act('github_sign_in')}>
              Sign in again
            </Btn>
          </Match>
          <Match when={auth()?.state === 'waiting'}>
            <Btn small kind="ghost" onClick={() => void act('github_cancel_sign_in')}>
              Cancel
            </Btn>
          </Match>
          <Match when={auth()?.state === 'signed_out'}>
            <Btn
              small
              kind={tokenOpen() ? 'ghost' : 'plain'}
              class={tokenOpen() ? 'bg-ink/5 text-ink' : ''}
              onClick={() => setTokenOpen(!tokenOpen())}
            >
              Token
              <ChevronDown size={14} class="transition-transform duration-150" classList={{ 'rotate-180': tokenOpen() }} />
            </Btn>
            <Btn small kind="primary" onClick={() => void act('github_sign_in')}>
              Sign in with GitHub
            </Btn>
          </Match>
        </Switch>
      </Row>
      <Show when={auth()?.state === 'waiting' && (auth() as Extract<GithubSignIn, { state: 'waiting' }>)}>
        {(w) => (
          <div class="flex flex-wrap items-center gap-x-4 gap-y-2 bg-panel px-4 py-3 sm:pl-[60px]">
            <div class="min-w-0 flex-1 basis-56">
              <div class="text-[12.5px] text-mute">
                Enter this code at <ExtLink href={w().verification_uri} label={w().verification_uri.replace(/^https?:\/\//, '')} />
              </div>
              <div class="mt-1 flex items-center gap-2">
                <span class="font-mono text-[19px] font-semibold tracking-[0.14em] select-all">{w().user_code}</span>
                <Btn small kind="ghost" onClick={() => void copy(w().user_code)}>
                  <Show when={copied()} fallback={<Copy size={13} />}>
                    <Check size={13} class="text-ok" />
                  </Show>
                  {copied() ? 'Copied' : 'Copy'}
                </Btn>
              </div>
            </div>
            <div class="text-[12.5px] text-mute tabular-nums">{expiresIn(w().expires_at - now())}</div>
          </div>
        )}
      </Show>
      <Show when={auth()?.state === 'signed_out' && tokenOpen()}>
        <KeyRow inset indent name="github.token" label="Personal access token" hint={tokenHint()} />
      </Show>
      <Show when={error() || (auth()?.state === 'signed_out' && (auth() as Extract<GithubSignIn, { state: 'signed_out' }>).error)}>
        {(e) => <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[60px]">{e()}</p>}
      </Show>
    </Show>
  )
}

function expiresIn(ms: number): string {
  if (ms <= 0) return 'Code expired'
  const min = Math.ceil(ms / 60000)
  return `Code expires in ${min} min`
}

function AgentKeys(props: {
  agent: AgentKind
  title: string
  status: { tone: Tone; text: string }
  detail: JSX.Element
  children: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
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
      detail="Runs Claude threads on cloud machines. Use either a subscription token or an API key."
    >
      <KeyRow
        inset
        indent
        name="claude.token"
        label="Subscription token"
        hint={
          <>
            Run <code class={code}>claude setup-token</code> on your computer and paste the token. Used before an API key.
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

function CodexAgent() {
  const status = (): { tone: Tone; text: string } =>
    hasSecret('codex.access_token')
      ? { tone: 'ok', text: 'Access token' }
      : hasSecret('openai.api_key')
        ? { tone: 'ok', text: 'API key' }
        : { tone: 'off', text: 'Machine sign-in' }
  return (
    <AgentKeys
      agent="codex"
      title="Codex"
      status={status()}
      detail={
        <>
          Uses an OpenAI API key or a Codex access token. Without either, each machine signs in with{' '}
          <code class={code}>codex login --device-auth</code>.
        </>
      }
    >
      <KeyRow
        inset
        indent
        name="openai.api_key"
        label="OpenAI API key"
        hint={
          <>
            From the <ExtLink href="https://platform.openai.com/api-keys" label="OpenAI Platform" />. OpenCode uses it too.
          </>
        }
      />
      <KeyRow
        inset
        indent
        name="codex.access_token"
        label="Codex access token"
        hint={
          <>
            For ChatGPT Business and Enterprise plans, from{' '}
            <ExtLink href="https://learn.chatgpt.com/docs/enterprise/access-tokens" label="Access tokens" />. Used before an API key.
          </>
        }
      />
    </AgentKeys>
  )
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
      detail={
        <>
          Uses the Anthropic, OpenAI and Gemini keys here, and its own. With none, it runs free models, or each machine signs in with{' '}
          <code class={code}>opencode auth login</code>.
        </>
      }
    >
      <KeyRow
        inset
        indent
        name="opencode.api_key"
        label="OpenCode Zen API key"
        hint={
          <>
            From <ExtLink href="https://opencode.ai/auth" label="OpenCode Zen" />, for its paid models.
          </>
        }
      />
      <KeyRow
        inset
        indent
        name="openrouter.api_key"
        label="OpenRouter API key"
        hint={
          <>
            From <ExtLink href="https://openrouter.ai/settings/keys" label="OpenRouter" />.
          </>
        }
      />
    </AgentKeys>
  )
}

function ProviderKeys(props: { p: ProviderInfo }) {
  const [open, setOpen] = createSignal(false)
  const detail = () => (
    <>
      {props.p.about}
      <Show when={props.p.keys_url}>
        {(url) => (
          <>
            {' '}
            Keys from <ExtLink href={url()} label={props.p.label} />.
          </>
        )}
      </Show>
    </>
  )
  return (
    <>
      <Row
        wide
        icon={
          <IconBox>
            <ProviderIcon provider={props.p.name} size={16} />
          </IconBox>
        }
        title={
          <>
            {props.p.label}
            <Dot tone={props.p.connected ? 'ok' : 'off'} text={props.p.connected ? 'Saved' : 'Not set'} />
          </>
        }
        detail={detail()}
      >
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
      <Show when={open()}>
        <For each={props.p.credentials}>{(c) => <KeyRow inset indent name={c.name} label={c.label} hint={c.hint} />}</For>
      </Show>
    </>
  )
}

function EnvFields(props: {
  label: string
  name: string
  value: string
  valuePlaceholder: string
  setLabel: (v: string) => void
  setName: (v: string) => void
  setValue: (v: string) => void
  onEnter: () => void
}) {
  return (
    <>
      <input
        class={inputClass}
        aria-label="Label"
        placeholder="Label, like Railway — corra"
        value={props.label}
        onInput={(e) => props.setLabel(e.currentTarget.value)}
      />
      <input
        class={`${inputClass} font-mono text-[12.5px]`}
        aria-label="Variable name"
        placeholder="NAME"
        spellcheck={false}
        autocapitalize="characters"
        value={props.name}
        onInput={(e) => props.setName(e.currentTarget.value)}
      />
      <input
        class={inputClass}
        type="password"
        autocomplete="off"
        aria-label="Value"
        placeholder={props.valuePlaceholder}
        value={props.value}
        onInput={(e) => props.setValue(e.currentTarget.value)}
        onKeyDown={(e) => e.key === 'Enter' && props.onEnter()}
      />
    </>
  )
}

const envGrid = 'grid grid-cols-1 gap-2 bg-panel px-4 py-3 sm:grid-cols-[minmax(0,1fr)_9rem_minmax(0,1fr)_auto]'

function EnvVars() {
  const [adding, setAdding] = createSignal(false)
  const [label, setLabel] = createSignal('')
  const [name, setName] = createSignal('')
  const [value, setValue] = createSignal('')
  const { run, error, fail: setError } = useAction()
  const ready = () => !!label().trim() && !!name().trim() && !!value()
  const close = () => {
    setAdding(false)
    setLabel('')
    setName('')
    setValue('')
    setError('')
  }
  const add = async () => {
    if (!ready()) return
    return run(async () => {
      await saveEnv({ label: label().trim(), var: name().trim(), value: value() })
      close()
    })
  }
  return (
    <Section title="Env vars" hint="Attached on each project's page">
      <Card>
        <For each={envSecrets() ?? []}>{(e) => <EnvRow e={e} />}</For>
        <Show when={adding()} fallback={<AddRow label="Add a variable" onClick={() => setAdding(true)} />}>
          <div class={envGrid}>
            <EnvFields
              label={label()}
              name={name()}
              value={value()}
              valuePlaceholder="Value"
              setLabel={setLabel}
              setName={setName}
              setValue={setValue}
              onEnter={() => void add()}
            />
            <div class="flex items-center gap-1">
              <Btn kind="primary" disabled={!ready()} onClick={() => void add()}>
                Add
              </Btn>
              <Btn kind="ghost" onClick={close}>
                Cancel
              </Btn>
            </div>
          </div>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function EnvRow(props: { e: EnvSecret }) {
  const [editing, setEditing] = createSignal(false)
  const [label, setLabel] = createSignal('')
  const [name, setName] = createSignal('')
  const [value, setValue] = createSignal('')
  const { run, error, fail: setError } = useAction()
  const users = () => usedBy(props.e.key)
  const toggle = () => {
    setLabel(props.e.label)
    setName(props.e.var)
    setValue('')
    setError('')
    setEditing(!editing())
  }
  const save = async () => {
    return run(async () => {
      await saveEnv({ key: props.e.key, label: label().trim(), var: name().trim(), value: value() || undefined })
      setEditing(false)
    })
  }
  return (
    <>
      <Row
        title={
          <>
            <span class="min-w-0 truncate">{props.e.label}</span>
            <Show when={props.e.label !== props.e.var}>
              <span class="font-mono text-[12px] font-normal text-mute">{props.e.var}</span>
            </Show>
          </>
        }
        detail={
          <span class="block truncate">
            {users().length
              ? `Used by ${users()
                  .map((p) => p.name)
                  .join(', ')}`
              : 'Not used by any project'}
          </span>
        }
      >
        <Btn small kind={editing() ? 'ghost' : 'plain'} class="min-w-[4.5rem]" onClick={toggle}>
          {editing() ? 'Cancel' : 'Edit'}
        </Btn>
      </Row>
      <Show when={editing()}>
        <div class={envGrid}>
          <EnvFields
            label={label()}
            name={name()}
            value={value()}
            valuePlaceholder="New value, or keep it"
            setLabel={setLabel}
            setName={setName}
            setValue={setValue}
            onEnter={() => void save()}
          />
          <div class="flex items-center gap-1">
            <Btn kind="primary" disabled={!label().trim() || !name().trim()} onClick={() => void save()}>
              Save
            </Btn>
            <InlineConfirm
              label="Remove"
              kind="danger-ghost"
              confirmLabel={users().length ? `Remove from ${users().length === 1 ? '1 project' : `${users().length} projects`}` : 'Remove'}
              danger
              onConfirm={() => deleteEnv(props.e.key).catch((e) => setError(errorText(e)))}
            />
          </div>
          <Show when={error()}>
            <p class="text-[12.5px] text-bad sm:col-span-4">{error()}</p>
          </Show>
        </div>
      </Show>
    </>
  )
}
