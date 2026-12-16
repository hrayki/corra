import { For, Match, Show, Switch, createEffect, createSignal, on, onMount, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import FolderUp from 'lucide-solid/icons/folder-up'
import Sparkles from 'lucide-solid/icons/sparkles'
import { call } from '../../lib/transport'
import { state, setState } from '../../lib/state'
import { chatgpt, claude, finishChatgpt, finishClaude, updateSettings } from '../../lib/hub'
import { now } from '../../lib/now'
import { useAction } from '../../lib/action'
import { MAX_BYTES, MAX_TOTAL_BYTES, readSkills, type SkillUpload } from '../../lib/skills'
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
import { ExtLink, KeyRow, hasSecret, refreshKeys } from './shared'
import { SignInForm } from '../SignInForm'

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

export function AgentsPage() {
  return (
    <Page
      title="Agents"
      subtitle="What every agent gets in Corra's threads. Skills reach a paired computer only while it applies Corra's setup."
    >
      <Section title="Sign-in">
        <Card>
          <ClaudeAgent />
          <AntigravityAgent />
          <CodexAgent />
          <OpencodeAgent />
        </Card>
      </Section>
      <Rules />
      <Skills />
      <GitIdentity />
      <Switches />
    </Page>
  )
}

function Rules() {
  const { run, busy, error } = useAction()
  const save = (text: string) => run(() => updateSettings({ agent_rules: text }))
  return (
    <Section title="Rules" hint="Every agent reads these in every project, before the project's own.">
      <TextBox label="Shared rules" mono rows={8} value={shared().rules} placeholder="# Working with me" busy={busy()} onSave={save} />
      <Problem text={error()} />
    </Section>
  )
}

function Skills() {
  const { run, busy, error, fail } = useAction()
  let picker: HTMLInputElement | undefined
  onMount(() => {
    if (picker) picker.webkitdirectory = true
  })
  const upload = async (files: FileList | null) => {
    if (!files?.length) return
    let skills: SkillUpload[]
    try {
      skills = await readSkills(Array.from(files))
    } catch (e) {
      fail(e instanceof Error ? e.message : String(e))
      return
    }
    await run(async () => {
      for (const s of skills) {
        const next = await call({ op: 'set_skill', name: s.name, files: s.files })
        setState('settings', next)
      }
    })
  }
  const remove = (name: string) =>
    run(async () => {
      setState('settings', await call({ op: 'delete_skill', name }))
    })
  const used = () => shared().skills.reduce((n, s) => n + s.bytes, 0)
  const note = () => {
    const files = reaching('skills', 'files')
    return files
      ? `${files.text} ${files.one ? 'reads' : 'read'} skills only from a folder in the home folder, so Corra links them there.`
      : undefined
  }
  return (
    <Section
      title="Skills"
      hint={`Folders with a SKILL.md that agents load when a task needs them, up to ${size(MAX_BYTES)} each and ${size(MAX_TOTAL_BYTES)} together. ${size(used())} used.`}
      note={note()}
    >
      <Card>
        <For each={shared().skills}>
          {(s) => (
            <Row
              icon={
                <IconBox>
                  <Sparkles size={15} />
                </IconBox>
              }
              title={<span class="truncate font-mono text-[13px]">{s.name}</span>}
              detail={`${s.files} ${s.files === 1 ? 'file' : 'files'} · ${size(s.bytes)}`}
            >
              <InlineConfirm
                label="Remove"
                kind="danger-ghost"
                confirmLabel="Remove"
                danger
                disabled={busy()}
                onConfirm={() => remove(s.name)}
              />
            </Row>
          )}
        </For>
        <label class="flex w-full cursor-pointer items-center gap-2 px-4 py-3 text-[13px] text-mute hover:bg-ink/[0.025] hover:text-ink max-md:min-h-12">
          <FolderUp size={15} />
          {busy() ? 'Adding…' : shared().skills.length ? 'Add or replace a skill folder' : 'Add a skill folder'}
          <input
            ref={picker}
            type="file"
            multiple
            class="sr-only"
            disabled={busy()}
            onChange={(e) => {
              const input = e.currentTarget
              void upload(input.files).finally(() => (input.value = ''))
            }}
          />
        </label>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`
  const mb = bytes / (1024 * 1024)
  return `${Number.isInteger(mb) ? mb : mb.toFixed(1)} MB`
}

function GitIdentity() {
  const [name, setName] = createSignal<string | null>(null)
  const [email, setEmail] = createSignal<string | null>(null)
  const { run, busy, error } = useAction()
  const shownName = () => name() ?? shared().git_name
  const shownEmail = () => email() ?? shared().git_email
  const dirty = () => shownName() !== shared().git_name || shownEmail() !== shared().git_email
  const save = () =>
    run(async () => {
      await updateSettings({ git_identity: { name: shownName().trim(), email: shownEmail().trim() } })
      setName(null)
      setEmail(null)
    })
  return (
    <Section title="Git identity" hint="On the agents' commits. Empty leaves it to each machine.">
      <Card>
        <div class="grid grid-cols-1 gap-2 px-4 py-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]">
          <input
            class={`${inputClass} max-md:h-10`}
            aria-label="Name"
            placeholder="Name"
            autocomplete="name"
            value={shownName()}
            onInput={(e) => setName(e.currentTarget.value)}
          />
          <input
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
      <Toggle
        label={props.title}
        on={props.on}
        disabled={props.busy}
        onChange={(on) => void props.run(() => updateSettings(props.change(on)))}
      />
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
  reveal?: number
  action?: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  createEffect(() => {
    if (props.startOpen) setOpen(true)
  })
  createEffect(
    on(
      () => props.reveal,
      (n) => n && setOpen(true),
      { defer: true },
    ),
  )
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
  const [adding, setAdding] = createSignal(false)
  const [reveal, setReveal] = createSignal(0)
  const [link, setLink] = createSignal('')
  const [lost, setLost] = createSignal(false)
  const { run, busy, error } = useAction()
  createEffect(
    on(
      () => state.conn,
      (conn) => {
        if (conn !== 'open') return
        const was = state.claude?.state
        void run(async () => {
          await claude('claude_auth')
          const now = state.claude
          if ((was === 'waking' || was === 'starting' || was === 'waiting') && now?.state === 'idle' && !now.error) setLost(true)
        })
      },
    ),
  )
  const auth = () => state.claude
  const active = () => !!auth() && auth()!.state !== 'idle'
  const machineName = () => {
    const a = auth()
    return a && 'machine' in a ? (state.machines[a.machine]?.name ?? 'a machine') : ''
  }
  createEffect(() => {
    const a = auth()
    if (a?.state === 'waiting') setLink(a.url)
  })
  createEffect(
    on(
      () => auth()?.state,
      (now, before) => {
        if (before === 'finishing' && now === 'idle') refreshKeys()
      },
    ),
  )
  const signIn = () => {
    setLost(false)
    setAdding(false)
    setReveal(reveal() + 1)
    void run(() => claude('claude_sign_in'))
  }
  const cancel = () => {
    setLost(false)
    void run(() => claude('claude_cancel_sign_in'))
  }
  const failed = () => {
    const a = auth()
    if (error()) return error()
    if (a?.state !== 'idle') return ''
    return a.error ?? (lost() ? 'The sign-in ended. Start it again.' : '')
  }
  const unset = () => !hasSecret('claude.token') && !hasSecret('anthropic.api_key')
  const status = (): { tone: Tone; text: string } =>
    active()
      ? { tone: 'accent', text: 'Signing in' }
      : hasSecret('claude.token')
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
      startOpen={active()}
      reveal={reveal()}
      action={
        <Show when={unset() && !active()}>
          <Btn small kind="primary" disabled={busy() || state.conn !== 'open'} onClick={signIn}>
            Sign in with Claude
          </Btn>
        </Show>
      }
    >
      <KeyRow
        inset
        indent
        open={adding()}
        onOpen={setAdding}
        name="claude.token"
        label="Subscription token"
        hint="Sign in with Claude to make one, or paste one you have. Used before an API key."
        extra={
          <Show when={!active()}>
            <Btn small kind="plain" class="ml-2" disabled={busy() || state.conn !== 'open'} onClick={signIn}>
              Sign in
            </Btn>
          </Show>
        }
      />
      <Show when={active() || failed()}>
        <div class="bg-panel px-4 py-3 sm:pl-[60px]">
          <Switch>
            <Match when={auth()?.state === 'waking' || auth()?.state === 'starting'}>
              <div class="flex flex-wrap items-center gap-3">
                <span class="inline-flex min-w-0 items-center gap-2 text-[13px]">
                  <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                  {auth()?.state === 'waking' ? `Waking ${machineName()}…` : `Starting the sign-in on ${machineName()}…`}
                </span>
                <Btn small kind="ghost" onClick={cancel}>
                  Cancel
                </Btn>
              </div>
            </Match>
            <Match when={auth()?.state === 'waiting' || auth()?.state === 'finishing'}>
              <SignInForm
                title="Sign in to Claude"
                detail="Sign in with your Claude account, then paste the code the page shows you."
                link="Open Claude sign-in"
                note={`Claude Code runs on ${machineName()} to make a subscription token, which goes straight to Corra.`}
                url={link()}
                disabled={auth()?.state === 'finishing'}
                onSend={(c) => run(() => finishClaude(c))}
                onCancel={cancel}
              />
            </Match>
            <Match when={failed()}>
              <div class="flex flex-wrap items-center gap-3">
                <p class="min-w-0 flex-1 text-[12.5px] text-bad">{failed()}</p>
                <Btn small kind="plain" disabled={busy() || state.conn !== 'open'} onClick={signIn}>
                  Try again
                </Btn>
              </div>
            </Match>
          </Switch>
        </div>
      </Show>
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
type SignedIn = Extract<ChatgptSignIn, { state: 'signed_in' }>

function codexStatus(a: ChatgptSignIn | null, key: boolean): { tone: Tone; text: string } {
  if (a?.state === 'signed_in' && a.plan) return { tone: 'ok', text: 'ChatGPT plan' }
  if (a?.state === 'waiting') return { tone: 'accent', text: 'Waiting for ChatGPT' }
  if (key) return { tone: 'ok', text: 'API key' }
  if (a?.state === 'ended') return { tone: 'warn', text: 'Sign-in ended' }
  if (a?.state === 'signed_in') return { tone: 'warn', text: 'Plan not allowed' }
  return { tone: 'off', text: 'Not set' }
}

function CodexAgent() {
  const { run, busy, error } = useAction()
  createEffect(() => {
    if (state.conn === 'open') void run(() => chatgpt('chatgpt_auth'))
  })
  const unset = () => state.chatgpt?.state === 'signed_out' && !hasSecret('openai.api_key')
  return (
    <AgentKeys
      agent="codex"
      title="Codex"
      status={codexStatus(state.chatgpt, hasSecret('openai.api_key'))}
      detail="Runs on your ChatGPT plan, or with an OpenAI API key."
      startOpen={state.chatgpt?.state === 'waiting'}
      action={
        <Show when={unset()}>
          <Btn small kind="primary" disabled={busy() || state.conn !== 'open'} onClick={() => void run(() => chatgpt('chatgpt_sign_in'))}>
            Continue with ChatGPT
          </Btn>
        </Show>
      }
    >
      <ChatgptRow />
      <Show when={error()}>
        <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[60px]">{error()}</p>
      </Show>
      <KeyRow
        inset
        indent
        name="openai.api_key"
        label="OpenAI API key"
        hint={
          <>
            From the <ExtLink href="https://platform.openai.com/api-keys" label="OpenAI Platform" />. Used when ChatGPT isn't signed in.
            OpenCode uses it too.
          </>
        }
      />
    </AgentKeys>
  )
}

function ChatgptRow() {
  const { run, busy, error } = useAction()
  const [pasted, setPasted] = createSignal('')
  const auth = () => state.chatgpt
  const act = (op: Parameters<typeof chatgpt>[0]) => run(() => chatgpt(op))
  const finish = () =>
    run(async () => {
      await finishChatgpt(pasted().trim())
      setPasted('')
    })
  const shownError = () => {
    const a = auth()
    return error() || (a && a.state !== 'signed_in' ? (a.error ?? '') : '')
  }
  const detail = (): JSX.Element => {
    const a = auth()
    switch (a?.state) {
      case 'signed_in':
        return a.plan ? (
          <>
            {a.email} · Every machine uses this sign-in. <ExtLink href="https://chatgpt.com/settings/usage" label="Manage usage" />
          </>
        ) : (
          `${a.email} · ChatGPT didn't allow Corra to use your plan.`
        )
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
        return a.plan ? { tone: 'ok', text: 'Signed in' } : { tone: 'warn', text: 'Plan not allowed' }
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
          <Match when={auth()?.state === 'signed_in' && (auth() as SignedIn)}>
            {(a) => (
              <>
                <Show when={!a().plan}>
                  <Btn small kind="primary" disabled={busy()} onClick={() => void act('chatgpt_sign_in')}>
                    Allow plan use
                  </Btn>
                </Show>
                <InlineConfirm
                  label="Sign out"
                  confirmLabel="Sign out"
                  danger
                  kind="plain"
                  class="min-w-[4.5rem]"
                  onConfirm={() => act('chatgpt_sign_out')}
                />
              </>
            )}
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
            <Btn small kind="primary" disabled={busy() || state.conn !== 'open'} onClick={() => void act('chatgpt_sign_in')}>
              Continue with ChatGPT
            </Btn>
          </Match>
        </Switch>
      </Row>
      <Show when={auth()?.state === 'waiting' && (auth() as Waiting)}>
        {(w) => (
          <div class="flex flex-col gap-2 bg-panel px-4 py-3 sm:pl-[60px]">
            <p class="text-[12.5px] text-mute">
              Sign in on ChatGPT and allow Corra. Your browser then ends on a page that doesn't load: copy that page's address and paste it
              here.
            </p>
            <div class="flex flex-wrap items-center gap-2">
              <a
                href={w().url}
                target="_blank"
                rel="noreferrer"
                class="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-line bg-raised px-3 text-[13px] font-medium hover:bg-ink/[0.04] max-md:h-10"
              >
                Open ChatGPT
                <ArrowUpRight size={13} />
              </a>
              <input
                class={`${inputClass} min-w-48 flex-1`}
                autocomplete="off"
                spellcheck={false}
                aria-label="The address your browser ended on"
                placeholder="http://127.0.0.1:1455/auth/callback?code=…"
                value={pasted()}
                onInput={(e) => setPasted(e.currentTarget.value)}
                onKeyDown={(e) => e.key === 'Enter' && pasted().trim() && void finish()}
              />
              <Btn kind="primary" disabled={!pasted().trim() || busy()} onClick={() => void finish()}>
                {busy() ? 'Signing in…' : 'Finish'}
              </Btn>
            </div>
            <p class="text-[12.5px] text-mute tabular-nums">{expiresIn(w().expires_at - now())}</p>
          </div>
        )}
      </Show>
      <Show when={shownError()}>{(e) => <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[60px]">{e()}</p>}</Show>
    </>
  )
}

function expiresIn(ms: number): string {
  if (ms <= 0) return 'This sign-in expired. Cancel and start again.'
  return `Finish within ${Math.ceil(ms / 60000)} min`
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
