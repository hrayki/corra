import { For, Show, createMemo, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import X from 'lucide-solid/icons/x'
import { call } from '../lib/transport'
import { hubConnected, state } from '../lib/state'
import { fitDisk, fitSize, paired, providerLabel, providerOf } from '../lib/catalog'
import { Btn, inputClass } from './controls'
import { Menu } from './menus'
import { attach, envSecrets, savedEnv } from '../lib/envs'
import { isPhone, machineLook, projectMachine } from '../lib/machines'
import { toneText } from '../lib/status'
import { LimitPicker, MainAndTagsPicker, PlaceAndKindPicker, formPill, projectPlaces } from './ProjectForm'
import { NamesInput, SETUP_HINTS, TextBox } from './SetupFields'
import { RepoPicker } from './RepoPicker'
import { ProjectIcon, ProviderIcon } from './icons'
import { href } from '../lib/route'
import { go } from '../lib/nav'
import { useAction } from '../lib/action'
import type { Project } from '../proto/Project'

function ProjectCard(props: { p: Project }) {
  const m = () => projectMachine(props.p)
  const where = () => {
    if (!paired(props.p.provider)) return providerLabel(props.p.provider)
    const name = m()?.name
    return !name ? 'No computer' : name === props.p.name ? 'Computer' : name
  }
  return (
    <a
      href={href({ kind: 'project', id: props.p.id })}
      class="flex min-w-0 items-center gap-2.5 rounded-xl border border-line bg-raised px-3 py-2.5 hover:border-faint max-md:py-3"
    >
      <Show when={props.p.icon} fallback={<ProviderIcon provider={props.p.provider} size={16} class="shrink-0 text-mute" />}>
        <ProjectIcon project={props.p} size={24} />
      </Show>
      <span class="min-w-0 flex-1">
        <span class="block truncate text-[13.5px] font-medium">{props.p.name}</span>
        <span class="block text-[12px] text-mute">
          {where()}
          <Show when={m()}>
            {(mm) => (
              <>
                {' · '}
                <span class={toneText[machineLook(mm()).tone]}>{machineLook(mm()).word}</span>
              </>
            )}
          </Show>
        </span>
      </span>
    </a>
  )
}

export function NewProject() {
  const hubUp = () => hubConnected()
  const existing = createMemo(() => Object.values(state.projects).sort((a, b) => a.name.localeCompare(b.name)))
  const [repos, setRepos] = createSignal<string[]>([])
  const [where, setWhere] = createSignal<string>('')
  const [allowMain, setAllowMain] = createSignal(false)
  const [env, setEnv] = createSignal<string[]>([])
  const [name, setName] = createSignal<string | null>(null)
  const [rules, setRules] = createSignal('')
  const [tools, setTools] = createSignal<string[]>([])
  const [packages, setPackages] = createSignal<string[]>([])
  const [script, setScript] = createSignal('')
  const { run, busy, error } = useAction()

  const machineFor = (key?: string) => (key?.startsWith('machine:') ? state.machines[key.slice(8)] : undefined)
  const places = createMemo(() =>
    projectPlaces().filter((p) => {
      const m = machineFor(p.key)
      return !m || !isPhone(m)
    }),
  )
  const place = () => {
    const chosen = places().find((p) => p.key === where())
    if (chosen) return chosen
    return places().find((p) => !machineFor(p.key) || machineFor(p.key)?.status === 'connected') ?? places()[0]
  }
  const [kindName, setKindName] = createSignal<string>('')
  const kinds = () => providerOf(place()?.key)?.kinds ?? []
  const kind = () => kinds().find((k) => k.name === kindName()) ?? kinds()[0]
  const [chosenSize, setChosenSize] = createSignal('4x8')
  const [chosenDisk, setChosenDisk] = createSignal<number | undefined>(undefined)
  const size = () => {
    const limits = kind()?.limits
    return limits ? fitSize(limits, chosenSize()) : chosenSize()
  }
  const diskGb = () => {
    const limits = kind()?.limits
    return limits ? fitDisk(limits, size(), chosenDisk()) : undefined
  }
  const onComputer = () => !!place()?.key.startsWith('machine:')

  const projectName = () => (name() ?? repos()[0]?.split('/').pop() ?? '').trim()
  const addable = () => (envSecrets() ?? []).filter((e) => !env().includes(e.key))

  const create = () => {
    const p = place()
    if (!projectName() || !p || busy()) return
    return run(async () => {
      const made = await call({
        op: 'create_project',
        name: projectName(),
        repos: repos(),
        provider: onComputer() ? undefined : p.key,
        kind: onComputer() ? undefined : kind()?.name,
        size: !onComputer() && kind()?.limits ? size() : undefined,
        disk_gb: onComputer() ? undefined : diskGb(),
        machine: onComputer() ? p.key.slice(8) : undefined,
        rules: rules(),
        tools: tools(),
        packages: packages(),
        script: script(),
        env: env(),
        allow_main: allowMain(),
      })
      go({ kind: 'project', id: made.id })
    })
  }

  const row = 'grid grid-cols-1 gap-x-4 gap-y-1.5 border-t border-line px-4 py-3.5 first:border-t-0 sm:grid-cols-[132px_1fr]'
  const label = 'text-[13px] font-medium sm:pt-1.5'
  const help = 'mt-1.5 text-[12.5px] text-mute'

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-5 flex items-center gap-2">
          <a
            href={href({ kind: 'home' })}
            aria-label="Back"
            class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[20px] font-semibold tracking-tight">Projects</h1>
        </div>
        <Show when={hubUp()} fallback={<p class="text-[13.5px] text-mute">Reconnecting to the hub…</p>}>
          <Show when={existing().length}>
            <div class="mb-8 grid grid-cols-2 gap-2 sm:grid-cols-3">
              <For each={existing()}>{(p) => <ProjectCard p={p} />}</For>
            </div>
          </Show>

          <h2 class="mb-2 px-1 text-[13.5px] font-semibold">New project</h2>
          <div class="rounded-xl border border-line bg-raised">
            <div class={row}>
              <span class={label}>Name</span>
              <input
                data-ui="input"
                aria-label="Name"
                class={`${inputClass} w-full sm:max-w-xs max-md:h-10`}
                placeholder="my-app"
                spellcheck={false}
                autocapitalize="off"
                value={projectName()}
                onInput={(e) => setName(e.currentTarget.value)}
              />
            </div>

            <div class={row}>
              <span class={label}>Runs on</span>
              <div>
                <Show
                  when={places().length}
                  fallback={<span class="text-[13px] text-warn">Connect a provider in Settings → Accounts, or pair a computer.</span>}
                >
                  <div class="flex flex-wrap items-center gap-2">
                    <PlaceAndKindPicker
                      places={places()}
                      selectedPlace={place()?.key}
                      onSelectPlace={(k) => setWhere(k)}
                      kinds={kinds()}
                      selectedKind={kind()}
                      onSelectKind={(k) => setKindName(k)}
                    />
                    <Show when={kind()?.limits}>
                      {(l) => (
                        <LimitPicker
                          limits={l()}
                          size={size()}
                          provider={place()?.key}
                          onChange={setChosenSize}
                          diskGb={chosenDisk()}
                          onDiskChange={setChosenDisk}
                        />
                      )}
                    </Show>
                  </div>
                  <Show when={kind()?.about}>
                    <p class={help}>{kind()!.about}</p>
                  </Show>
                </Show>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Repos</span>
              <div>
                <Show when={repos().length}>
                  <div class="mb-2 flex flex-wrap items-center gap-1.5">
                    <For each={repos()}>
                      {(r) => (
                        <span class="inline-flex h-7 max-w-full items-center gap-1 rounded-md bg-ink/[0.05] pr-1 pl-2 font-mono text-[12px]">
                          <span class="min-w-0 truncate">{r}</span>
                          <button
                            data-ui="button"
                            aria-label={`Remove ${r}`}
                            class="flex size-5 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                            onClick={() => setRepos(repos().filter((x) => x !== r))}
                          >
                            <X size={12} />
                          </button>
                        </span>
                      )}
                    </For>
                  </div>
                </Show>
                <div class="max-w-sm">
                  <RepoPicker placeholder="Add a repo" exclude={repos()} onPick={(r) => setRepos([...repos(), r])} />
                </div>
                <p class={help}>Cloned into the project's folder. A project can have none.</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Rules</span>
              <div>
                <TextBox label="Rules" mono rows={4} value={rules()} placeholder="# How to work on this project" onInput={setRules} />
                <p class={help}>{SETUP_HINTS.rules}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Tools</span>
              <div>
                <NamesInput label="Tools" names={tools()} placeholder="node@22 go@latest" onChange={setTools} />
                <p class={help}>{SETUP_HINTS.tools}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Packages</span>
              <div>
                <NamesInput label="System packages" names={packages()} placeholder="ffmpeg sqlite3" onChange={setPackages} />
                <p class={help}>{SETUP_HINTS.packages}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Setup script</span>
              <div>
                <TextBox
                  label="Setup script"
                  mono
                  code
                  rows={3}
                  value={script()}
                  placeholder="For what tools and packages can't do"
                  onInput={setScript}
                />
                <p class={help}>{SETUP_HINTS.script}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Env vars</span>
              <div>
                <div class="flex flex-wrap items-center gap-1.5">
                  <For each={env()}>
                    {(k) => (
                      <span class="inline-flex h-7 max-w-full items-center gap-1.5 rounded-md bg-ink/[0.05] pr-1 pl-2 text-[12.5px]">
                        <span class="truncate">{savedEnv(k)?.label ?? k}</span>
                        <Show when={savedEnv(k) && savedEnv(k)!.label !== savedEnv(k)!.var}>
                          <span class="font-mono text-[11.5px] text-faint">{savedEnv(k)!.var}</span>
                        </Show>
                        <button
                          data-ui="button"
                          aria-label={`Remove ${savedEnv(k)?.label ?? k}`}
                          class="flex size-5 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                          onClick={() => setEnv(env().filter((x) => x !== k))}
                        >
                          <X size={12} />
                        </button>
                      </span>
                    )}
                  </For>
                  <Show
                    when={addable().length}
                    fallback={
                      <Show when={!env().length}>
                        <span class="text-[13px] text-mute sm:pt-1">None saved yet</span>
                      </Show>
                    }
                  >
                    <Menu
                      label="Attach an env var"
                      class={formPill}
                      items={addable().map((e) => ({
                        label: e.label,
                        hint: e.label !== e.var ? e.var : undefined,
                        onSelect: () => setEnv(attach(env(), e.key)),
                      }))}
                    >
                      Attach
                    </Menu>
                  </Show>
                </div>
                <p class={help}>Saved once in Settings → Accounts, then attached to the projects that use them.</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Main and tags</span>
              <MainAndTagsPicker value={allowMain()} onChange={setAllowMain} />
            </div>
          </div>

          <div class="mt-5 flex flex-wrap items-center gap-3">
            <Btn kind="primary" class="max-md:h-10" disabled={!projectName() || !place() || busy()} onClick={() => void create()}>
              {busy() ? 'Creating…' : 'Create project'}
            </Btn>
            <Show when={!projectName()}>
              <span class="text-[12.5px] text-mute">Give it a name, or add a repo to name it after.</span>
            </Show>
            <Show when={projectName() && !place()}>
              <span class="text-[12.5px] text-mute">
                Connect a provider in Settings → Accounts, or pair a computer, so it has somewhere to run.
              </span>
            </Show>
          </div>
          <Show when={error()}>
            <p class="mt-3 text-[12.5px] text-bad">{error()}</p>
          </Show>
        </Show>
      </div>
    </div>
  )
}
