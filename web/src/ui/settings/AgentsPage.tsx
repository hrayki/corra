import { For, Show, createSignal, onMount, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import FolderUp from 'lucide-solid/icons/folder-up'
import Sparkles from 'lucide-solid/icons/sparkles'
import { call } from '../../lib/transport'
import { state, setState } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import { useAction } from '../../lib/action'
import { MAX_BYTES, MAX_TOTAL_BYTES, readSkills, type SkillUpload } from '../../lib/skills'
import type { AgentKind } from '../../proto/AgentKind'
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
import { ExtLink, KeyRow, code, hasSecret } from './shared'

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
      subtitle="What every agent gets in corra's threads. Skills reach a paired computer only while it applies corra's setup."
    >
      <Section title="Sign-in">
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
      ? `${files.text} ${files.one ? 'reads' : 'read'} skills only from a folder in the home folder, so corra links them there.`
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
              <InlineConfirm label="Remove" confirmLabel="Remove" danger disabled={busy()} onConfirm={() => remove(s.name)} />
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
  ['opencode.api_key', 'Zen'],
  ['openrouter.api_key', 'OpenRouter'],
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
