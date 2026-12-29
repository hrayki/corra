import { For, Show, batch, createMemo, createRoot, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import X from 'lucide-solid/icons/x'
import { call } from '../lib/transport'
import { hubAround, hubConnected, state } from '../lib/state'
import { USUAL_SIZE, fitDisk, fitSize, paired, providerLabel, providerOf } from '../lib/catalog'
import { About } from './about'
import { Btn, inputClass } from './controls'
import { Card, Problem } from './kit'
import { isPhone, machineLook, projectMachine } from '../lib/machines'
import { toneText } from '../lib/status'
import { PlaceAndKindPicker, SizePicker, projectPlaces } from './ProjectForm'
import { MainLine, SetupLines, type Setup } from './SetupLines'
import { RepoPicker } from './RepoPicker'
import { ProjectIcon, ProviderIcon } from './icons'
import { href } from '../lib/route'
import { replaceRoute } from '../lib/nav'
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

const NO_SETUP: Setup = { rules: '', env: [], script: '' }

const link = 'text-ink underline decoration-line underline-offset-2 hover:decoration-ink'

const draft = createRoot(() => {
  const [repos, setRepos] = createSignal<string[]>([])
  const [where, setWhere] = createSignal('')
  const [kindName, setKindName] = createSignal('')
  const [chosenSize, setChosenSize] = createSignal<string>()
  const [chosenDisk, setChosenDisk] = createSignal<number>()
  const [allowMain, setAllowMain] = createSignal(false)
  const [name, setName] = createSignal<string | null>(null)
  const [setup, setSetup] = createSignal<Setup>(NO_SETUP)
  const started = () => {
    const s = setup()
    return repos().length > 0 || !!name() || !!where() || allowMain() || !!s.rules || !!s.script || s.env.length > 0
  }
  const clear = () =>
    batch(() => {
      setRepos([])
      setWhere('')
      setKindName('')
      setChosenSize(undefined)
      setChosenDisk(undefined)
      setAllowMain(false)
      setName(null)
      setSetup(NO_SETUP)
    })
  return {
    repos,
    setRepos,
    where,
    setWhere,
    kindName,
    setKindName,
    chosenSize,
    setChosenSize,
    chosenDisk,
    setChosenDisk,
    allowMain,
    setAllowMain,
    name,
    setName,
    setup,
    setSetup,
    started,
    clear,
  }
})

export function NewProject() {
  const { repos, setRepos, where, setWhere, kindName, setKindName, chosenSize, setChosenSize, chosenDisk, setChosenDisk } = draft
  const { allowMain, setAllowMain, name, setName, setup, setSetup, started, clear } = draft
  const existing = createMemo(() => Object.values(state.projects).sort((a, b) => a.name.localeCompare(b.name)))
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
    const ready = places().filter((p) => !machineFor(p.key) || machineFor(p.key)?.status === 'connected')
    const uses = (key: string) =>
      existing().filter((p) => (paired(p.provider) ? `machine:${p.default_machine}` : p.provider) === key).length
    return (
      ready.reduce<(typeof ready)[number] | undefined>((best, p) => (best && uses(best.key) >= uses(p.key) ? best : p), undefined) ??
      places()[0]
    )
  }
  const kinds = () => providerOf(place()?.key)?.kinds ?? []
  const kind = () => kinds().find((k) => k.name === kindName()) ?? kinds()[0]
  const size = () => {
    const limits = kind()?.limits
    return limits ? fitSize(limits, chosenSize()) : (chosenSize() ?? USUAL_SIZE)
  }
  const diskGb = () => {
    const limits = kind()?.limits
    return limits ? fitDisk(limits, size(), chosenDisk()) : undefined
  }
  const onComputer = () => !!place()?.key.startsWith('machine:')

  const projectName = () => (name() ?? repos()[0]?.split('/').pop() ?? '').trim()
  const badName = () => !/^[A-Za-z0-9._-]*$/.test(projectName())
  const nameNote = () => {
    const wanted = projectName()
    if (badName()) return 'Use only letters, digits, “-”, “_” and “.”.'
    const taken = new Set(existing().map((p) => p.name))
    if (!taken.has(wanted)) return ''
    let n = 2
    while (taken.has(`${wanted}-${n}`)) n++
    return `You already have a ${wanted}, so this one will be called ${wanted}-${n}.`
  }
  const ready = () => hubConnected() && !!projectName() && !badName() && !!place() && !busy()
  const placeText = () => [kind()?.about, kind()?.limits && providerOf(place()?.key)?.billed].filter(Boolean).join(' ')

  const create = () => {
    const p = place()
    if (!p || !ready()) return
    return run(async () => {
      const made = await call({
        op: 'create_project',
        name: projectName(),
        repos: repos(),
        provider: onComputer() ? undefined : p.key,
        kind: onComputer() ? undefined : kind()?.name,
        size: !onComputer() && kind()?.limits && chosenSize() ? size() : undefined,
        disk_gb: onComputer() ? undefined : diskGb(),
        machine: onComputer() ? p.key.slice(8) : undefined,
        ...setup(),
        allow_main: allowMain(),
      })
      clear()
      replaceRoute({ kind: 'project', id: made.id })
    })
  }

  const row = 'grid grid-cols-1 gap-x-4 gap-y-1.5 px-4 py-3 sm:grid-cols-[96px_1fr]'
  const label = 'text-[13.5px] font-medium sm:pt-1.5'

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-5 flex items-center gap-2">
          <a
            href={href({ kind: 'home' })}
            data-nav="back"
            aria-label="Back"
            class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[20px] font-semibold tracking-tight">New project</h1>
        </div>
        <Show when={hubAround()} fallback={<p class="text-[13.5px] text-mute">Reconnecting to the hub…</p>}>
          <Card>
            <div class={row}>
              <span class={label}>Repo</span>
              <div class="flex min-w-0 flex-col gap-2">
                <Show when={repos().length}>
                  <div class="flex flex-wrap items-center gap-1.5">
                    <For each={repos()}>
                      {(r) => (
                        <span class="inline-flex h-8 max-w-full items-center gap-1 rounded-md bg-ink/[0.05] pr-1 pl-2 font-mono text-[12px] max-md:h-10">
                          <span class="min-w-0 truncate">{r}</span>
                          <button
                            data-ui="button"
                            type="button"
                            aria-label={`Remove ${r}`}
                            class="flex size-6 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                            onClick={() => setRepos(repos().filter((x) => x !== r))}
                          >
                            <X size={12} />
                          </button>
                        </span>
                      )}
                    </For>
                  </div>
                </Show>
                <RepoPicker
                  placeholder={repos().length ? 'Add another repo' : 'Pick a repo, or leave it empty'}
                  exclude={repos()}
                  onPick={(r) => setRepos([...repos(), r])}
                />
              </div>
            </div>

            <div class={row}>
              <label class={label} for="project-name">
                Name
              </label>
              <div>
                <input
                  data-ui="input"
                  id="project-name"
                  class={`${inputClass} w-full max-md:h-10 sm:max-w-md`}
                  placeholder="my-app"
                  spellcheck={false}
                  autocapitalize="off"
                  value={projectName()}
                  onInput={(e) => setName(e.currentTarget.value)}
                  onKeyDown={(e) => e.key === 'Enter' && void create()}
                />
                <Show when={nameNote()}>
                  <p class="mt-1.5 text-[12.5px]" classList={{ 'text-bad': badName(), 'text-mute': !badName() }}>
                    {nameNote()}
                  </p>
                </Show>
              </div>
            </div>

            <div class={row}>
              <span class={label}>
                <Show when={placeText()} fallback="Runs on">
                  <About name="Runs on">{placeText()}</About>
                </Show>
              </span>
              <div>
                <Show
                  when={places().length}
                  fallback={
                    <p class="text-[13px] text-mute sm:pt-1.5">
                      Nowhere yet:{' '}
                      <a href={href({ kind: 'settings', page: 'accounts' })} class={link}>
                        add a provider
                      </a>{' '}
                      or{' '}
                      <a href={href({ kind: 'settings', page: 'machines', pair: true })} class={link}>
                        pair a computer
                      </a>
                      .
                    </p>
                  }
                >
                  <div class="flex flex-wrap items-center gap-1.5">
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
                        <SizePicker
                          limits={l()}
                          size={size()}
                          onChange={setChosenSize}
                          diskGb={chosenDisk()}
                          onDiskChange={setChosenDisk}
                        />
                      )}
                    </Show>
                  </div>
                </Show>
              </div>
            </div>

            <SetupLines setup={setup()} onChange={(change) => setSetup({ ...setup(), ...change })}>
              <MainLine value={allowMain()} onChange={async (v) => setAllowMain(v)} />
            </SetupLines>
          </Card>

          <div class="mt-4 flex flex-wrap items-center gap-3">
            <Btn kind="primary" class="max-md:h-10" disabled={!ready()} onClick={() => void create()}>
              {busy() ? 'Creating…' : 'Create project'}
            </Btn>
            <Show when={started() && !busy()}>
              <Btn kind="ghost" class="max-md:h-10" onClick={clear}>
                Clear
              </Btn>
            </Show>
            <Show when={!projectName() && place()}>
              <span class="text-[12.5px] text-mute">Pick a repo or type a name first.</span>
            </Show>
          </div>
          <Problem text={error()} />

          <Show when={existing().length}>
            <h2 class="mt-10 mb-2.5 px-1 text-[13.5px] font-semibold">Your projects</h2>
            <div class="grid grid-cols-2 gap-2 sm:grid-cols-3">
              <For each={existing()}>{(p) => <ProjectCard p={p} />}</For>
            </div>
          </Show>
        </Show>
      </div>
    </div>
  )
}
