import { For, Show, createSignal, type JSX } from 'solid-js'
import { deleteEnv, envFailed, envSecrets, saveEnv, usedBy } from '../../lib/envs'
import type { EnvSecret } from '../../proto/EnvSecret'
import { AddRow, Btn, InlineConfirm, inputClass, takesFocus } from '../controls'
import { Card, Fold, Problem, Section } from '../kit'
import { errorText, useAction } from '../../lib/action'
import { counted, listed } from './shared'

type Draft = { label: string; var: string; value: string }

const field = `${inputClass} max-md:h-10`

function Fields(props: { draft: Draft; change: (d: Partial<Draft>) => void; keep?: boolean; onEnter: () => void; children: JSX.Element }) {
  return (
    <div class="grid grid-cols-1 gap-2 px-4 py-3 sm:grid-cols-2 sm:pl-[var(--indent,1rem)]">
      <input
        data-ui="input"
        ref={(el) => props.keep || takesFocus(el)}
        class={field}
        aria-label="Label"
        placeholder="Label, like Railway — corra"
        value={props.draft.label}
        onInput={(e) => props.change({ label: e.currentTarget.value })}
      />
      <input
        data-ui="input"
        class={`${field} font-mono text-[12.5px]`}
        aria-label="Variable name"
        placeholder="NAME"
        spellcheck={false}
        autocapitalize="characters"
        value={props.draft.var}
        onInput={(e) => props.change({ var: e.currentTarget.value })}
      />
      <input
        data-ui="input"
        class={`${field} sm:col-span-2`}
        type="password"
        autocomplete="off"
        aria-label="Value"
        placeholder={props.keep ? 'New value, or leave empty to keep it' : 'Value'}
        value={props.draft.value}
        onInput={(e) => props.change({ value: e.currentTarget.value })}
        onKeyDown={(e) => e.key === 'Enter' && props.onEnter()}
      />
      <div class="flex flex-wrap items-center gap-1 sm:col-span-2">{props.children}</div>
    </div>
  )
}

const EMPTY: Draft = { label: '', var: '', value: '' }

export function EnvVars() {
  const [adding, setAdding] = createSignal(false)
  const [draft, setDraft] = createSignal(EMPTY)
  const { run, busy, error, clear } = useAction()
  const list = () => envSecrets() ?? []
  const ready = () => !!draft().label.trim() && !!draft().var.trim() && !!draft().value && !busy()
  const close = () => {
    setAdding(false)
    setDraft(EMPTY)
    clear()
  }
  const add = async () => {
    if (!ready()) return
    const d = draft()
    if (await run(() => saveEnv({ label: d.label.trim(), var: d.var.trim(), value: d.value }))) close()
  }
  return (
    <Section title="Env vars" hint="Attach them on a project's page.">
      <Card>
        <Show when={!envSecrets()}>
          <p class="px-4 py-3 text-[13px] text-mute">{envFailed() ? errorText(envFailed()) : 'Loading…'}</p>
        </Show>
        <For each={list()}>{(e) => <EnvRow e={e} />}</For>
        <Show when={adding()} fallback={<AddRow label="Add a variable" onClick={() => setAdding(true)} />}>
          <div class="bg-panel">
            <Fields draft={draft()} change={(d) => setDraft({ ...draft(), ...d })} onEnter={() => void add()}>
              <Btn small kind="primary" class="max-md:h-10" disabled={!ready()} onClick={() => void add()}>
                Add
              </Btn>
              <Btn small kind="ghost" class="max-md:h-10" onClick={close}>
                Cancel
              </Btn>
            </Fields>
          </div>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function EnvRow(props: { e: EnvSecret }) {
  const [open, setOpen] = createSignal(false)
  const [draft, setDraft] = createSignal(EMPTY)
  const { run, busy, error, fail, clear } = useAction()
  const users = () => usedBy(props.e.key).map((p) => p.name)
  const used = () => (users().length > 1 ? counted(users().length, 'project') : (users()[0] ?? 'Not used'))
  const changed = () => draft().label.trim() !== props.e.label || draft().var.trim() !== props.e.var || !!draft().value
  const ready = () => changed() && !!draft().label.trim() && !!draft().var.trim() && !busy()
  const toggle = () => {
    setDraft({ label: props.e.label, var: props.e.var, value: '' })
    clear()
    setOpen(!open())
  }
  const save = async () => {
    if (!ready()) return
    const d = draft()
    const ok = await run(() => saveEnv({ key: props.e.key, label: d.label.trim(), var: d.var.trim(), value: d.value || undefined }))
    if (ok) setOpen(false)
  }
  return (
    <Fold
      name={props.e.label}
      detail={props.e.label === props.e.var ? undefined : <span class="font-mono text-[12px]">{props.e.var}</span>}
      value={<span class="block max-w-28 truncate">{used()}</span>}
      open={open()}
      onToggle={toggle}
    >
      <div>
        <Fields draft={draft()} change={(d) => setDraft({ ...draft(), ...d })} keep onEnter={() => void save()}>
          <Btn small kind="primary" class="max-md:h-10" disabled={!ready()} onClick={() => void save()}>
            Save
          </Btn>
          <InlineConfirm
            label="Remove"
            kind="danger-ghost"
            class="max-md:h-10"
            confirmLabel={users().length ? `Remove from ${counted(users().length, 'project')}` : 'Remove'}
            danger
            detail={
              users().length
                ? `Removes ${props.e.var} and its value. ${listed(users())} will run without it.`
                : `Removes ${props.e.var} and its value. No project uses it.`
            }
            onConfirm={() => deleteEnv(props.e.key).catch((e) => fail(errorText(e)))}
          />
          <Show when={users().length > 1}>
            <span class="ml-auto text-[12.5px] text-mute">Used by {listed(users())}</span>
          </Show>
        </Fields>
        <Show when={error()}>
          <p class="px-4 pb-3 text-[12.5px] text-bad sm:pl-[var(--indent,1rem)]">{error()}</p>
        </Show>
      </div>
    </Fold>
  )
}
