import { For, Show, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { state, updateSettings } from '../../lib/store'
import { providers } from '../../lib/catalog'
import { deleteEnv, envSecrets, saveEnv, usedBy } from '../../lib/envs'
import type { EnvSecret } from '../../proto/EnvSecret'
import type { KindInfo } from '../../proto/KindInfo'
import type { ProviderInfo } from '../../proto/ProviderInfo'
import { Btn, ProviderIcon, inputClass } from '../bits'
import { RepoPicker } from '../RepoPicker'
import { Card, InlineConfirm, KeyRow, Section, Status, secretNames } from './shared'

const KNOWN = new Set(['claude.token', 'anthropic.api_key', 'gemini.api_key', 'github.token', 'exa.api_key'])

export function SecretsTab() {
  const others = () =>
    (secretNames() ?? []).filter((n) => !KNOWN.has(n) && !providers().some((p) => p.credentials.some((c) => c.name === n)))
  return (
    <>
      <MachineSetup />
      <GitHub />
      <AgentKeys />
      <Exa />
      <Providers />
      <EnvVars />
      <Show when={others().length}>
        <Section title="Other keys" hint="Saved earlier; nothing in corra reads them.">
          <Card>
            <For each={others()}>{(n) => <KeyRow name={n} label={n} />}</For>
          </Card>
        </Section>
      </Show>
    </>
  )
}

function GitHub() {
  return (
    <Section
      title="GitHub"
      hint="The hub keeps this key: it clones and pushes for machines, and works with pull requests, issues and checks for agents."
    >
      <Card>
        <KeyRow
          name="github.token"
          label="GitHub token"
          hint="Fine-grained, for your repos: Contents, Pull requests and Issues read and write, Actions and Checks read."
        />
      </Card>
    </Section>
  )
}

function AgentKeys() {
  return (
    <Section title="Agent credentials">
      <Card>
        <KeyRow name="claude.token" label="Claude token" hint="From claude setup-token: your subscription." />
        <KeyRow name="anthropic.api_key" label="Anthropic API key" hint="Billed per use, from the Anthropic Console." />
        <KeyRow
          name="gemini.api_key"
          label="Gemini API key"
          hint="Optional for Antigravity. Without it, each machine signs in with Google."
        />
      </Card>
    </Section>
  )
}

function Exa() {
  return (
    <Section title="Exa" hint="Optional. The hub keeps this key and exposes all Exa web search, fetch and research tools to every agent.">
      <Card>
        <KeyRow name="exa.api_key" label="Exa API key" hint="From dashboard.exa.ai/api-keys." />
      </Card>
    </Section>
  )
}

const range = (xs: number[]) => {
  const lo = Math.min(...xs)
  const hi = Math.max(...xs)
  return lo === hi ? `${lo}` : `${lo}–${hi}`
}

function kindLine(k: KindInfo) {
  const parts = [
    k.limits
      ? `Up to ${Math.max(...k.limits.cpus)} CPUs, ${Math.max(...k.limits.memory_gb)} GB`
      : k.sizes.length
        ? `${range(k.sizes.map((s) => s.cpu))} cores, ${range(k.sizes.map((s) => s.memory_gb))} GB`
        : 'Any size',
  ]
  parts.push(k.kvm ? 'Has KVM' : 'No KVM')
  if (k.max_hours) parts.push(`${k.max_hours} hours at most`)
  return parts.join(' · ')
}

function ProviderRow(props: { p: ProviderInfo }) {
  const [open, setOpen] = createSignal<boolean>(!props.p.connected)
  return (
    <div>
      <button
        class="flex w-full items-start gap-3 px-3.5 py-3 text-left hover:bg-ink/[0.025]"
        onClick={() => setOpen(!open())}
        aria-expanded={open()}
      >
        <div class="min-w-0 flex-1">
          <div class="flex flex-wrap items-center gap-x-2.5 gap-y-0.5">
            <span class="flex items-center gap-2 text-[13.5px] font-medium">
              <ProviderIcon provider={props.p.name} size={15} />
              {props.p.label}
            </span>
            <Status ok={props.p.connected} text={props.p.connected ? 'Connected' : 'Not connected'} />
          </div>
          <div class="mt-0.5 text-[12.5px] text-mute">{props.p.about}</div>
        </div>
        <ChevronDown size={15} class="mt-1 shrink-0 text-faint transition-transform" classList={{ 'rotate-180': open() }} />
      </button>
      <Show when={open()}>
        <div class="space-y-3 px-3.5 pb-3.5">
          <div class="divide-y divide-line">
            <For each={props.p.credentials}>{(c) => <KeyRow inset name={c.name} label={c.label} hint={c.hint} />}</For>
          </div>
          <div>
            <div class="mb-1 text-[12px] font-medium text-mute">{props.p.kinds.length > 1 ? 'Kinds of machine' : 'Machines'}</div>
            <div class="divide-y divide-line rounded-lg border border-line">
              <For each={props.p.kinds}>
                {(k) => (
                  <div class="px-3 py-2">
                    <div class="flex flex-wrap items-baseline gap-x-2">
                      <span class="text-[13px] font-medium">{k.label}</span>
                      <span class="text-[12px] text-faint">{kindLine(k)}</span>
                    </div>
                    <div class="text-[12.5px] text-mute">{k.about}</div>
                    <div class="text-[12.5px] text-mute">Asleep: {k.sleeps}</div>
                  </div>
                )}
              </For>
            </div>
          </div>
        </div>
      </Show>
    </div>
  )
}

function Providers() {
  const list = () => providers().filter((p) => p.creates_machines)
  return (
    <Section title="Cloud providers">
      <Card>
        <For each={list()}>{(p) => <ProviderRow p={p} />}</For>
      </Card>
    </Section>
  )
}

function EnvVars() {
  const [label, setLabel] = createSignal('')
  const [name, setName] = createSignal('')
  const [value, setValue] = createSignal('')
  const [error, setError] = createSignal('')
  const ready = () => !!label().trim() && !!name().trim() && !!value()
  const add = async () => {
    if (!ready()) return
    setError('')
    try {
      await saveEnv({ label: label().trim(), var: name().trim(), value: value() })
      setLabel('')
      setName('')
      setValue('')
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <Section title="Env vars">
      <Card>
        <For each={envSecrets() ?? []} fallback={<p class="px-3.5 py-3 text-[13px] text-mute">None yet.</p>}>
          {(e) => <EnvRow e={e} />}
        </For>
      </Card>
      <div class="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_10rem_minmax(0,1fr)_auto]">
        <input
          class={inputClass}
          placeholder="Label, like Railway — corra"
          value={label()}
          onInput={(e) => setLabel(e.currentTarget.value)}
        />
        <input
          class={`${inputClass} font-mono text-[12.5px]`}
          placeholder="NAME"
          spellcheck={false}
          autocapitalize="characters"
          value={name()}
          onInput={(e) => setName(e.currentTarget.value)}
        />
        <input
          class={inputClass}
          type="password"
          autocomplete="off"
          placeholder="Value"
          value={value()}
          onInput={(e) => setValue(e.currentTarget.value)}
          onKeyDown={(e) => e.key === 'Enter' && void add()}
        />
        <Btn disabled={!ready()} onClick={() => void add()}>
          Add
        </Btn>
      </div>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}

function EnvRow(props: { e: EnvSecret }) {
  const [editing, setEditing] = createSignal(false)
  const [label, setLabel] = createSignal('')
  const [name, setName] = createSignal('')
  const [value, setValue] = createSignal('')
  const [error, setError] = createSignal('')
  const users = () => usedBy(props.e.key)
  const open = () => {
    setLabel(props.e.label)
    setName(props.e.var)
    setValue('')
    setError('')
    setEditing(!editing())
  }
  const save = async () => {
    setError('')
    try {
      await saveEnv({ key: props.e.key, label: label().trim(), var: name().trim(), value: value() || undefined })
      setEditing(false)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <div class="px-3.5 py-2.5">
      <div class="flex items-center gap-2">
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 flex-wrap items-baseline gap-x-2">
            <span class="truncate text-[13px] font-medium">{props.e.label}</span>
            <Show when={props.e.label !== props.e.var}>
              <span class="font-mono text-[12px] text-mute">{props.e.var}</span>
            </Show>
          </div>
          <div class="truncate text-[12.5px]" classList={{ 'text-mute': users().length > 0, 'text-faint': !users().length }}>
            {users().length
              ? `Used by ${users()
                  .map((p) => p.name)
                  .join(', ')}`
              : 'Not used by any project'}
          </div>
        </div>
        <InlineConfirm
          label="Remove"
          confirmLabel={users().length ? `Remove from ${users().length === 1 ? '1 project' : `${users().length} projects`}` : 'Remove'}
          danger
          onConfirm={() => deleteEnv(props.e.key).catch((e) => setError((e as Error).message))}
        />
        <Btn small onClick={open}>
          Edit
        </Btn>
      </div>
      <Show when={editing()}>
        <div class="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_10rem_minmax(0,1fr)_auto]">
          <input class={inputClass} aria-label="Label" value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
          <input
            class={`${inputClass} font-mono text-[12.5px]`}
            aria-label="Variable name"
            spellcheck={false}
            value={name()}
            onInput={(e) => setName(e.currentTarget.value)}
          />
          <input
            class={inputClass}
            type="password"
            autocomplete="off"
            placeholder="New value, or keep it"
            value={value()}
            onInput={(e) => setValue(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && void save()}
          />
          <Btn kind="primary" disabled={!label().trim() || !name().trim()} onClick={() => void save()}>
            Save
          </Btn>
        </div>
      </Show>
      <Show when={error()}>
        <p class="mt-1.5 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </div>
  )
}

function MachineSetup() {
  const [saved, setSaved] = createSignal(false)
  const [error, setError] = createSignal('')
  const value = () => String(state.settings.setup_repo ?? '')
  const save = async (r: string) => {
    setError('')
    try {
      await updateSettings({ setup_repo: r })
      setSaved(true)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <Section title="Setup repo" hint="Corra reads its corra/ folder: shared/ for every machine and setups/<name>/ for each project setup.">
      <RepoPicker value={value()} placeholder="Pick your setup repo" onPick={(r) => void save(r)} />
      <Show when={saved()}>
        <p class="mt-2 text-[12.5px] text-mute">Saved. Machines pick it up on next wake or Re-run setup.</p>
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}
