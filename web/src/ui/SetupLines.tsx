import { For, Show, createSignal, untrack, type JSX } from 'solid-js'
import X from 'lucide-solid/icons/x'
import { attach, envSecrets, savedEnv } from '../lib/envs'
import { mcpOfProject } from '../lib/mcp'
import { AddLabel, addRowClass } from './controls'
import { Fold } from './kit'
import { McpFold } from './Mcp'
import { Menu } from './menus'
import { formPill } from './ProjectForm'
import { NewEnv } from './settings/EnvVars'
import { Told } from './Told'
import { SETUP_HINTS, TextBox, hasUnsaved } from './SetupFields'

export type Setup = { rules: string; env: string[]; script: string }

type Part = keyof Setup | 'mcp'

const PARTS: Part[] = ['rules', 'env', 'mcp', 'script']

const NAMES: Record<Part, string> = {
  rules: 'Rules',
  env: 'Env vars',
  mcp: 'MCP servers',
  script: 'Setup script',
}

const HINTS: Record<keyof Setup, string> = {
  ...SETUP_HINTS,
  env: 'Other projects and managers can use a saved variable too. Change or remove it in Settings › Accounts.',
}

const ADDS: Record<Part, string> = {
  rules: 'What every agent here reads first.',
  env: 'Keys and other values its agents need.',
  mcp: 'Tools from other apps, like your notes.',
  script: 'What a new machine needs, like ffmpeg or Node 22.',
}

type Saving = { scope: string; busy: boolean; save: (change: Partial<Setup>) => Promise<boolean> }

type Lines = { setup: Setup; onChange: (change: Partial<Setup>) => void; saving?: Saving }

export function SetupLines(
  props: Lines & {
    parts?: Part[]
    project?: string
    more?: { name: string; detail: string; onSelect: () => void }[]
    children?: JSX.Element
  },
) {
  const servers = () => (props.project ? mcpOfProject(props.project) : [])
  const unsaved = (part: Part) => !!props.saving && hasUnsaved(`${props.saving.scope}:${part}`)
  const [open, setOpen] = createSignal<Part[]>(untrack(() => PARTS.filter(unsaved)))
  const filled = (part: Part) => {
    if (part === 'mcp') return servers().length > 0
    const value = props.setup[part]
    return typeof value === 'string' ? !!value.trim() : value.length > 0
  }
  const parts = () => (props.parts ?? PARTS).filter((part) => part !== 'mcp' || props.project)
  const shown = () => parts().filter((part) => open().includes(part) || filled(part) || unsaved(part))
  const rest = () => parts().filter((part) => !shown().includes(part))
  const toggle = (part: Part) => setOpen(open().includes(part) ? open().filter((x) => x !== part) : [...open(), part])
  return (
    <>
      <For each={shown()}>
        {(part) =>
          part === 'mcp' ? (
            <McpFold
              to={{ project: props.project! }}
              has={servers()}
              about="Every thread here can use them. Change or remove one in Settings › Accounts."
              open={open().includes(part)}
              onToggle={() => toggle(part)}
            />
          ) : (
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
                <p class="mt-1.5 text-[12.5px] text-mute">
                  <Told text={HINTS[part]} />
                </p>
              </div>
            </Fold>
          )
        }
      </For>
      {props.children}
      <Show when={rest().length || props.more?.length}>
        <Menu
          label={props.parts ? 'Add more' : 'Add to the project'}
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

function summary(part: keyof Setup, setup: Setup): JSX.Element {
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
  }
}

function Field(props: Lines & { part: keyof Setup }) {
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
      return <TextBox {...text('script')} code placeholder={'apt-get install -y ffmpeg\nmise use -g node@22'} />
    case 'env':
      return <EnvField env={props.setup.env} onChange={(env) => props.onChange({ env })} />
  }
}

function EnvField(props: { env: string[]; onChange: (env: string[]) => void }) {
  const addable = () => (envSecrets() ?? []).filter((e) => !props.env.includes(e.key))
  const [making, setMaking] = createSignal(false)
  return (
    <>
      <div class="flex flex-wrap items-center gap-1.5" classList={{ hidden: making() && !props.env.length && !addable().length }}>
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
        <Show when={!envSecrets() && !props.env.length}>
          <span class="text-[13px] text-mute">Loading…</span>
        </Show>
        <Show when={addable().length}>
          <Menu
            label="Attach an env var"
            class={`${formPill} max-md:h-10`}
            items={addable().map((e) => ({
              label: e.label,
              hint: e.label !== e.var ? e.var : undefined,
              onSelect: () => props.onChange(attach(props.env, e.key)),
            }))}
          >
            Attach a saved one
          </Menu>
        </Show>
        <Show when={envSecrets() && !making()}>
          <button data-ui="button" type="button" class={`${formPill} max-md:h-10`} onClick={() => setMaking(true)}>
            New variable
          </button>
        </Show>
      </div>
      <Show when={making()}>
        <div class="-mx-4 mt-2">
          <NewEnv onSaved={(e) => props.onChange(attach(props.env, e.key))} close={() => setMaking(false)} />
        </div>
      </Show>
    </>
  )
}
