import { For, Show, createSignal, untrack, type JSX } from 'solid-js'
import X from 'lucide-solid/icons/x'
import { attach, envSecrets, savedEnv } from '../lib/envs'
import { AddLabel, Pick, addRowClass } from './controls'
import { Fold, Setting } from './kit'
import { Menu } from './menus'
import { MAIN_POLICY, formPill } from './ProjectForm'
import { NamesInput, SETUP_HINTS, TextBox, hasUnsaved } from './SetupFields'

export type Setup = { rules: string; env: string[]; tools: string[]; packages: string[]; script: string }

type Part = keyof Setup

const PARTS: Part[] = ['rules', 'env', 'tools', 'packages', 'script']

const NAMES: Record<Part, string> = {
  rules: 'Rules',
  env: 'Env vars',
  tools: 'Tools',
  packages: 'Packages',
  script: 'Setup script',
}

const HINTS: Record<Part, string> = {
  ...SETUP_HINTS,
  env: 'Saved once in Settings › Accounts, then attached to the projects that use them. Attaching one for a variable already here swaps it.',
}

const ADDS: Record<Part, string> = {
  rules: 'What every agent here reads first.',
  env: 'Keys and values you saved in Accounts.',
  tools: 'Installed with mise, like node@22.',
  packages: 'Installed with apt, like ffmpeg.',
  script: "For what tools and packages can't do.",
}

type Saving = { scope: string; busy: boolean; save: (change: Partial<Setup>) => Promise<boolean> }

type Lines = { setup: Setup; onChange: (change: Partial<Setup>) => void; saving?: Saving }

export function SetupLines(props: Lines & { more?: { name: string; detail: string; onSelect: () => void }[]; children?: JSX.Element }) {
  const unsaved = (part: Part) => !!props.saving && hasUnsaved(`${props.saving.scope}:${part}`)
  const [open, setOpen] = createSignal<Part[]>(untrack(() => PARTS.filter(unsaved)))
  const filled = (part: Part) => {
    const value = props.setup[part]
    return typeof value === 'string' ? !!value.trim() : value.length > 0
  }
  const shown = () => PARTS.filter((part) => open().includes(part) || filled(part) || unsaved(part))
  const rest = () => PARTS.filter((part) => !shown().includes(part))
  const toggle = (part: Part) => setOpen(open().includes(part) ? open().filter((x) => x !== part) : [...open(), part])
  return (
    <>
      <For each={shown()}>
        {(part) => (
          <Fold
            name={NAMES[part]}
            detail={summary(part, props.setup)}
            value={
              <Show when={!open().includes(part) && unsaved(part)}>
                <span class="text-warn">Not saved</span>
              </Show>
            }
            open={open().includes(part)}
            onToggle={() => toggle(part)}
          >
            <div class="px-4 py-3">
              <Field part={part} setup={props.setup} saving={props.saving} onChange={props.onChange} />
              <p class="mt-1.5 text-[12.5px] text-mute">{HINTS[part]}</p>
            </div>
          </Fold>
        )}
      </For>
      {props.children}
      <Show when={rest().length || props.more?.length}>
        <Menu
          label="Add to the project"
          class={addRowClass}
          items={[
            ...rest().map((part) => ({ label: NAMES[part], detail: ADDS[part], onSelect: () => setOpen([...open(), part]) })),
            ...(props.more ?? []).map((m) => ({ label: m.name, detail: m.detail, onSelect: m.onSelect })),
          ]}
        >
          <AddLabel label={`Add ${offered([...rest().map((part) => NAMES[part]), ...(props.more ?? []).map((m) => m.name)])}`} />
        </Menu>
      </Show>
    </>
  )
}

const SINGLE = ['Setup script', 'Icon']

function offered(all: string[]): string {
  const names = all.map((name) =>
    SINGLE.includes(name) ? `${/^[AEIOU]/.test(name) ? 'an' : 'a'} ${name.toLowerCase()}` : name.toLowerCase(),
  )
  if (names.length > 3) return `${names.slice(0, 3).join(', ')} and more`
  return names.length > 1 ? `${names.slice(0, -1).join(', ')} or ${names[names.length - 1]}` : (names[0] ?? '')
}

function summary(part: Part, setup: Setup): JSX.Element {
  const mono = (text: string) => <span class="font-mono text-[12px]">{text}</span>
  const firstLine = (text: string) => text.trim().split('\n')[0]
  switch (part) {
    case 'rules':
      return firstLine(setup.rules).replace(/^#+\s*/, '')
    case 'script':
      return mono(firstLine(setup.script))
    case 'env':
      return envSecrets()
        ? setup.env.map((k) => savedEnv(k)?.label ?? 'A removed one').join(', ')
        : `${setup.env.length} ${setup.env.length === 1 ? 'variable' : 'variables'}`
    default:
      return mono(setup[part].join(' '))
  }
}

function Field(props: Lines & { part: Part }) {
  const lines = (text: string, least: number) => Math.min(24, Math.max(least, text.split('\n').length + 2))
  const text = (part: 'rules' | 'script') => ({
    label: NAMES[part],
    mono: true,
    value: props.setup[part],
    rows: lines(props.setup[part], part === 'rules' ? 8 : 4),
    scope: props.saving && `${props.saving.scope}:${part}`,
    busy: props.saving?.busy,
    ...(props.saving
      ? { onSave: (value: string) => props.saving!.save({ [part]: value }) }
      : { onInput: (value: string) => props.onChange({ [part]: value }) }),
  })
  switch (props.part) {
    case 'rules':
      return <TextBox {...text('rules')} placeholder="# How to work on this project" />
    case 'script':
      return <TextBox {...text('script')} code placeholder="pnpm install" />
    case 'tools':
      return (
        <NamesInput
          label="Tools"
          names={props.setup.tools}
          placeholder="node@22 go@latest"
          onChange={(tools) => props.onChange({ tools })}
        />
      )
    case 'packages':
      return (
        <NamesInput
          label="System packages"
          names={props.setup.packages}
          placeholder="ffmpeg sqlite3"
          onChange={(packages) => props.onChange({ packages })}
        />
      )
    case 'env':
      return <EnvField env={props.setup.env} onChange={(env) => props.onChange({ env })} />
  }
}

function EnvField(props: { env: string[]; onChange: (env: string[]) => void }) {
  const addable = () => (envSecrets() ?? []).filter((e) => !props.env.includes(e.key))
  return (
    <div class="flex flex-wrap items-center gap-1.5">
      <For each={props.env}>
        {(key) => {
          const saved = () => savedEnv(key)
          return (
            <span
              class="inline-flex h-8 max-w-full items-center gap-1.5 rounded-md bg-ink/[0.05] pr-1 pl-2 text-[12.5px] max-md:h-10"
              title={saved() ? `${saved()!.label} sets ${saved()!.var}` : envSecrets() ? 'It was removed from Settings' : undefined}
            >
              <Show
                when={saved()}
                fallback={
                  <>
                    <Show when={envSecrets()} fallback={<span class="text-mute">Loading…</span>}>
                      <span class="text-warn">Removed variable</span>
                    </Show>
                  </>
                }
              >
                {(e) => (
                  <>
                    <span class="truncate">{e().label}</span>
                    <Show when={e().label !== e().var}>
                      <span class="font-mono text-[11.5px] text-faint">{e().var}</span>
                    </Show>
                  </>
                )}
              </Show>
              <button
                data-ui="button"
                type="button"
                aria-label={`Remove ${saved()?.label ?? 'this variable'}`}
                class="flex size-6 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                onClick={() => props.onChange(props.env.filter((x) => x !== key))}
              >
                <X size={12} />
              </button>
            </span>
          )
        }}
      </For>
      <Show
        when={addable().length}
        fallback={
          <Show when={!props.env.length}>
            <span class="text-[13px] text-mute">{envSecrets() ? 'None saved yet.' : 'Loading…'}</span>
          </Show>
        }
      >
        <Menu
          label="Attach an env var"
          class={`${formPill} max-md:h-10`}
          items={addable().map((e) => ({
            label: e.label,
            hint: e.label !== e.var ? e.var : undefined,
            onSelect: () => props.onChange(attach(props.env, e.key)),
          }))}
        >
          Attach
        </Menu>
      </Show>
    </div>
  )
}

export function MainLine(props: { value: boolean; onChange: (allowMain: boolean) => Promise<unknown> }) {
  const policy = () => MAIN_POLICY.find((m) => m.value === props.value)!
  return (
    <Setting name="Main and tags" about={policy().hint}>
      <Pick<boolean>
        label="Main and tags"
        shown={policy().label}
        choices={MAIN_POLICY.map((m) => ({ label: m.label, detail: m.hint, value: m.value }))}
        save={props.onChange}
        onError={() => undefined}
      />
    </Setting>
  )
}
