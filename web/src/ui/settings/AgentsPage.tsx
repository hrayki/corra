import { Show, createSignal } from 'solid-js'
import { updateSettings } from '../../lib/hub'
import { route } from '../../lib/nav'
import { useAction } from '../../lib/action'
import type { SettingChange } from '../../proto/SettingChange'
import { Btn, Toggle, inputClass } from '../controls'
import { Card, Fold, Page, Problem, Setting } from '../kit'
import { TextBox, hasUnsaved } from '../SetupFields'
import { FlashNote, counted, reaching, shared, useFlash } from './shared'
import { SkillPage, Skills } from './Skills'

const RULES = 'settings:agents:rules'

export function AgentsPage() {
  const opened = () => {
    const r = route()
    return r.kind === 'settings' ? r.skill : undefined
  }
  return (
    <Show
      when={opened()}
      keyed
      fallback={
        <Page title="Agents" subtitle="What every agent gets in every project.">
          <section>
            <Card>
              <Rules />
              <GitIdentity />
              <Switches />
            </Card>
          </section>
          <Skills />
        </Page>
      }
    >
      {(name) => <SkillPage name={name} />}
    </Show>
  )
}

function Rules() {
  const { run, busy, error } = useAction()
  const flash = useFlash()
  const [open, setOpen] = createSignal(hasUnsaved(RULES))
  const [unsaved, setUnsaved] = createSignal(false)
  const lines = () => shared().rules.trimEnd().split('\n').length
  const toggle = () => {
    setUnsaved(hasUnsaved(RULES))
    setOpen(!open())
  }
  const save = async (text: string) => {
    const ok = await run(() => updateSettings({ agent_rules: text }))
    if (ok) flash.flash()
    return ok
  }
  return (
    <Fold
      name="Shared rules"
      value={
        <Show when={!open() && unsaved()} fallback={shared().rules.trim() ? counted(lines(), 'line') : 'None'}>
          <span class="text-warn">Not saved</span>
        </Show>
      }
      open={open()}
      onToggle={toggle}
    >
      <div class="px-4 py-3">
        <p class="mb-2.5 text-[12.5px] text-mute">Every agent reads these in every project, before the project's own.</p>
        <TextBox
          label="Shared rules"
          mono
          rows={Math.min(26, Math.max(10, lines() + 2))}
          scope={RULES}
          value={shared().rules}
          placeholder="# Working with me"
          busy={busy()}
          onSave={save}
        />
        <div class="flex flex-wrap items-center gap-x-3">
          <FlashNote show={flash.on()} />
          <Problem text={error()} />
        </div>
      </div>
    </Fold>
  )
}

function GitIdentity() {
  const [open, setOpen] = createSignal(false)
  const [name, setName] = createSignal<string | null>(null)
  const [email, setEmail] = createSignal<string | null>(null)
  const { run, busy, error } = useAction()
  const flash = useFlash()
  const shownName = () => name() ?? shared().git_name
  const shownEmail = () => email() ?? shared().git_email
  const dirty = () => shownName() !== shared().git_name || shownEmail() !== shared().git_email
  const discard = () => {
    setName(null)
    setEmail(null)
  }
  const save = async () => {
    const ok = await run(async () => {
      await updateSettings({ git_identity: { name: shownName().trim(), email: shownEmail().trim() } })
      discard()
    })
    if (ok) flash.flash()
  }
  return (
    <Fold
      name="Git identity"
      value={<span class="block max-w-44 truncate sm:max-w-md">{shared().git_name || shared().git_email || 'Each machine’s own'}</span>}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <div class="px-4 py-3">
        <p class="mb-2.5 text-[12.5px] text-mute">On the agents' commits. Empty leaves it to each machine.</p>
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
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
        </div>
        <Show when={dirty() || flash.on()}>
          <div class="mt-2 flex min-h-7 items-center gap-2">
            <Show when={dirty()} fallback={<FlashNote show />}>
              <Btn small kind="primary" class="max-md:h-10" disabled={busy()} onClick={() => void save()}>
                Save
              </Btn>
              <Btn small kind="ghost" class="max-md:h-10" disabled={busy()} onClick={discard}>
                Discard
              </Btn>
            </Show>
          </div>
        </Show>
        <Problem text={error()} />
      </div>
    </Fold>
  )
}

function SettingSwitch(props: { name: string; about: string; on: boolean; change: (on: boolean) => SettingChange }) {
  const { run, busy, error } = useAction()
  return (
    <Setting name={props.name} about={props.about} note={error() ? <span class="text-bad">{error()}</span> : undefined}>
      <Toggle label={props.name} on={props.on} disabled={busy()} onChange={(on) => void run(() => updateSettings(props.change(on)))} />
    </Setting>
  )
}

const said = (parts: (string | false | undefined)[]) => parts.filter(Boolean).join(' ')

function Switches() {
  const memory = () => {
    const none = reaching('memory', 'missing')
    return said(['Agents keep notes from one session for the next.', none && `${none.text} ${none.one ? 'has' : 'have'} no memory.`])
  }
  const attribution = () => {
    const none = reaching('attribution', 'missing')
    const account = reaching('attribution', 'account')
    return said([
      'Agents credit themselves in commits and pull requests.',
      none && `${none.text} ${none.one ? 'adds' : 'add'} none.`,
      account && `${account.text} ${account.one ? 'follows its' : 'follow their'} account's setting.`,
    ])
  }
  const telemetry = () => {
    const none = reaching('telemetry', 'missing')
    return said(['Agents send usage and error reports to their makers.', none && `${none.text} ${none.one ? 'sends' : 'send'} none.`])
  }
  return (
    <>
      <SettingSwitch name="Agent memory" about={memory()} on={shared().memory} change={(on) => ({ agent_memory: on })} />
      <SettingSwitch name="AI attribution" about={attribution()} on={shared().attribution} change={(on) => ({ ai_attribution: on })} />
      <SettingSwitch name="Telemetry" about={telemetry()} on={shared().telemetry} change={(on) => ({ agent_telemetry: on })} />
    </>
  )
}
