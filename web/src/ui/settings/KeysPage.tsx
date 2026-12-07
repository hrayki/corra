import { For, Show, createSignal } from 'solid-js'
import { providers } from '../../lib/catalog'
import { deleteEnv, envSecrets, saveEnv, usedBy } from '../../lib/envs'
import type { EnvSecret } from '../../proto/EnvSecret'
import { Btn, inputClass } from '../bits'
import { AddRow, Card, InlineConfirm, KeyRow, Page, Problem, Row, Section, secretNames } from './shared'

const KNOWN = new Set(['claude.token', 'anthropic.api_key', 'gemini.api_key', 'github.token', 'exa.api_key'])

const code = 'font-mono text-[12px]'

export function KeysPage() {
  const others = () =>
    (secretNames() ?? []).filter((n) => !KNOWN.has(n) && !providers().some((p) => p.credentials.some((c) => c.name === n)))
  return (
    <Page title="Keys" subtitle="Tokens the hub keeps, and env vars for your projects.">
      <Section title="GitHub">
        <Card>
          <KeyRow
            name="github.token"
            label="GitHub token"
            hint="Fine-grained. Contents, Pull requests and Issues read and write; Actions and Checks read."
          />
        </Card>
      </Section>
      <Section title="Agents">
        <Card>
          <KeyRow
            name="claude.token"
            label="Claude token"
            hint={
              <>
                Your subscription, from <code class={code}>claude setup-token</code>.
              </>
            }
          />
          <KeyRow name="anthropic.api_key" label="Anthropic API key" hint="Billed per use, from the Anthropic Console." />
          <KeyRow
            name="gemini.api_key"
            label="Gemini API key"
            hint="Optional, for Antigravity. Without it, each machine signs in with Google."
          />
        </Card>
      </Section>
      <Section title="Tools">
        <Card>
          <KeyRow name="exa.api_key" label="Exa API key" hint="Optional. Gives every agent Exa's web search, fetch and research tools." />
        </Card>
      </Section>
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
  const [error, setError] = createSignal('')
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
    setError('')
    try {
      await saveEnv({ label: label().trim(), var: name().trim(), value: value() })
      close()
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <Section title="Env vars" hint="Saved here, attached on each project's page">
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
  const [error, setError] = createSignal('')
  const users = () => usedBy(props.e.key)
  const toggle = () => {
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
              onConfirm={() => deleteEnv(props.e.key).catch((e) => setError((e as Error).message))}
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
