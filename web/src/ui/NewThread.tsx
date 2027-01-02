import { For, Show, createEffect, createMemo, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Cloud from '~glyph/cloud'
import ChevronsUpDown from 'lucide-solid/icons/chevrons-up-down'
import Folder from '~glyph/folder'
import { call } from '../lib/transport'
import { liveStatus, loaded, state } from '../lib/state'
import { InputBox, SendButton, useInput } from './Composer'
import { createChoice, createStarter, newestThread } from './starting'
import { ProjectIcon, ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { ThreadLine } from './ThreadLine'
import { kin } from '../lib/lists'
import { FolderPicker } from './FolderPicker'
import { isManager, projectList } from '../lib/managers'
import { quietMenu } from './controls'
import { providerLabel, providerOf } from '../lib/catalog'
import { folderBasename, machineLook, projectFolder, projectMachine, recentFolders } from '../lib/machines'
import type { CallOf } from '../lib/reply'
import type { Project } from '../proto/Project'
import { needsYou, toneText } from '../lib/status'
import { prefs } from '../lib/prefs'
import { href } from '../lib/route'
import { go } from '../lib/nav'
import { atBottom } from '../lib/bottom'

const starter = createStarter('new')

const choice = createChoice()
const [fresh, setFresh] = createSignal(false)

export function NoProjects() {
  return (
    <div class="m-auto px-4 py-8 text-center">
      <h2 class="text-[20px] font-semibold tracking-tight text-balance">No projects yet</h2>
      <p class="mx-auto mt-2 max-w-sm text-[13.5px] text-mute">
        Make a project from a GitHub repo or pair a computer in Settings to start a thread.
      </p>
      <div class="mt-5 flex justify-center gap-5">
        <a class="relative tap text-[13px] underline decoration-line underline-offset-4" href={href({ kind: 'new-project' })}>
          New project
        </a>
        <a
          class="relative tap text-[13px] underline decoration-line underline-offset-4"
          href={href({ kind: 'settings', page: 'machines', pair: true })}
        >
          Pair a computer
        </a>
      </div>
    </div>
  )
}

export function NewThread(props: { project?: string }) {
  const projects = createMemo(() => projectList().sort((a, b) => a.name.localeCompare(b.name)))
  const [wantedName, setWantedName] = createSignal<string | undefined>(props.project ?? prefs.lastProject.get())
  const [selectedId, setSelectedId] = createSignal<string>()
  const [pinned, setPinned] = createSignal(false)
  const recentProject = () => state.projects[newestThread((t) => !isManager(t))?.project ?? '']
  const wantedProject = (list: Project[]) => {
    const found = list.find((p) => p.name === wantedName())
    return found ?? (props.project ? undefined : (recentProject() ?? list[0]))
  }
  createEffect(() => {
    if (pinned() || !loaded()) return
    const found = wantedProject(projects())
    if (!found) return
    setSelectedId(found.id)
    setPinned(true)
  })
  createEffect(
    on(
      () => props.project,
      (projectName) => {
        if (!projectName) return
        setWantedName(projectName)
        const found = projects().find((p) => p.name === projectName)
        setSelectedId(found?.id)
        setPinned(!!found)
      },
      { defer: true },
    ),
  )
  const project = createMemo<Project | undefined>(() => {
    const list = projects()
    if (pinned()) {
      const id = selectedId()
      return id ? list.find((p) => p.id === id) : undefined
    }
    return wantedProject(list)
  })
  const missing = () => (props.project && loaded() ? `No project is called ${props.project}` : '')
  const machine = () => (project() ? projectMachine(project()!) : undefined)
  const makes = () => !!providerOf(project()?.provider)?.creates_machines
  const home = () => (project() ? projectFolder(project()!) : '~')

  const [folder, setFolder] = createSignal('')
  const [manualFolders, setManualFolders] = createSignal<Record<string, string>>({})
  const [browsing, setBrowsing] = createSignal(false)
  const setManualFolder = (path: string) => {
    setFolder(path)
    const id = project()?.id
    if (id) setManualFolders((folders) => ({ ...folders, [id]: path }))
  }
  createEffect(
    on(
      () => project()?.id,
      (id) => {
        setBrowsing(false)
        if (id) setFolder(manualFolders()[id] ?? prefs.lastFolder(id).get() ?? home())
      },
    ),
  )
  const cwd = () => folder().trim() || home()
  const folderName = (path: string) => (path === home() ? 'Project folder' : path === '~' ? 'Home folder' : folderBasename(path))
  const folderItems = createMemo<MenuItem[]>(() => {
    const p = project()
    if (!p) return []
    const recent = recentFolders(p)
      .filter((path) => path !== cwd())
      .slice(0, cwd() === home() ? 5 : 4)
    const paths = [...new Set([home(), cwd(), ...recent])]
    return [
      ...paths.map((path) => ({ label: folderName(path), detail: path, checked: path === cwd(), onSelect: () => setManualFolder(path) })),
      'sep',
      { label: 'Another folder…', onSelect: () => setBrowsing(true) },
    ]
  })

  const { agent, settings, pickers } = choice.use(machine)
  const input = useInput(() => 'new')
  const dictatedIn = () => ({ project: project()?.id })
  const [starting, setStarting] = createSignal(false)
  const busy = () => starting() || !!starter.uploading()
  createEffect(() => {
    if (project() && !makes()) setFresh(false)
  })

  const start = async () => {
    const p = project()
    if (!input.hasContent() || !p || busy()) return
    setStarting(true)
    const place = cwd()
    prefs.lastProject.set(p.name)
    prefs.lastFolder(p.id).set(place)
    const making: Omit<CallOf<'create_thread'>, 'input'> = {
      op: 'create_thread',
      project: p.id,
      agent: agent(),
      cwd: place === home() ? undefined : place,
      settings: settings(),
      fresh: (makes() && fresh()) || undefined,
    }
    const started = await starter.start({
      input,
      agent: making.agent,
      settings: making.settings,
      like: JSON.stringify(making),
      make: (parts, client_id) => call({ ...making, input: parts, client_id }),
    })
    if (started) {
      choice.clear()
      setFresh(false)
    }
    setStarting(false)
  }

  const projectItems = createMemo<MenuItem[]>(() => {
    const items: MenuItem[] = projects().map((p) => ({
      label: p.name,
      icon: (
        <Show when={p.icon} fallback={<ProviderIcon provider={p.provider} mono size={14} />}>
          <ProjectIcon project={p} size={14} />
        </Show>
      ),
      checked: project()?.id === p.id,
      onSelect: () => {
        setWantedName(p.name)
        setSelectedId(p.id)
        setPinned(true)
      },
    }))
    items.push(...(items.length ? (['sep'] as MenuItem[]) : []), { label: 'New project…', onSelect: () => go({ kind: 'new-project' }) })
    return items
  })
  const place = 'inline-flex h-8 shrink-0 items-center gap-1.5 text-[13px] max-md:h-10'
  const chevron = () => <ChevronsUpDown size={13} class="shrink-0 text-faint @max-md:hidden" />
  const machineName = () => (makes() ? providerLabel(project()?.provider) : (machine()?.name ?? 'No computer'))
  const where = () => (
    <Show
      when={!fresh()}
      fallback={
        <>
          <Cloud size={14} class="shrink-0" />
          <span>
            Fresh<span class="@max-lg:hidden"> machine</span>
          </span>
        </>
      }
    >
      <ProviderIcon provider={machine()?.provider ?? project()?.provider ?? ''} mono size={14} class="shrink-0" />
      <span classList={{ '@max-lg:hidden': !!machine() }}>{machineName()}</span>
      <Show when={machine()}>
        {(m) => (
          <>
            <span class="text-faint @max-lg:hidden">·</span>
            <span class={toneText[machineLook(m()).tone]}>{machineLook(m()).word}</span>
          </>
        )}
      </Show>
    </Show>
  )
  const machineItems = createMemo<MenuItem[]>(() => [
    {
      label: 'The project’s machine',
      icon: <ProviderIcon provider={project()?.provider ?? ''} mono size={14} />,
      detail: `Shared by every thread in ${project()?.name}, and keeps its files.`,
      checked: !fresh(),
      onSelect: () => setFresh(false),
    },
    {
      label: 'A fresh machine',
      icon: <Cloud size={14} />,
      detail: 'For this thread only. It’s deleted when you settle or trash the thread, or when its time runs out.',
      checked: fresh(),
      onSelect: () => setFresh(true),
    },
  ])
  const ready = loaded
  const hasAnyTarget = () => projects().length > 0

  const asking = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => !t.hidden_at && !t.settled_at && needsYou(liveStatus(t)))
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const recentHere = createMemo(() => {
    const p = project()
    if (!p) return []
    const shown = new Set(asking().map((x) => x.id))
    return Object.values(state.threads)
      .filter((th) => !th.hidden_at && !shown.has(th.id) && !kin().nested.has(th.id) && th.project === p.id)
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 3)
  })

  return (
    <div class="flex min-h-0 flex-1 flex-col">
      <div class="flex h-14 shrink-0 items-center gap-1 px-2 md:hidden">
        <a
          href={href({ kind: 'home' })}
          aria-label="Back to threads"
          class="flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5"
        >
          <ArrowLeft size={18} />
        </a>
        <h1 class="text-[16px] font-semibold">New thread</h1>
      </div>
      <Show
        when={hasAnyTarget()}
        fallback={
          <Show when={ready()}>
            <NoProjects />
          </Show>
        }
      >
        <div class="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto px-4 pt-6 pb-4 [mask-image:linear-gradient(to_bottom,transparent,black_1.5rem,black_calc(100%-1rem),transparent)] sm:px-6">
          <div data-ui="content" class="mx-auto w-full max-w-3xl space-y-6">
            <Show when={asking().length}>
              <section>
                <h2 class="mb-2 flex items-center gap-2 px-1 text-[13px] font-semibold">
                  Needs you
                  <span class="num rounded-md bg-warn/15 px-1.5 py-px text-[11.5px] font-medium text-warn">{asking().length}</span>
                </h2>
                <div class="overflow-hidden rounded-xl border border-line bg-raised">
                  <For each={asking()}>{(t) => <ThreadLine t={t} project />}</For>
                </div>
              </section>
            </Show>
            <Show when={recentHere().length}>
              <section>
                <h2 class="mb-2 px-1 text-[13px] font-semibold">Recent in {project()?.name}</h2>
                <div class="overflow-hidden rounded-xl border border-line bg-raised">
                  <For each={recentHere()}>{(t) => <ThreadLine t={t} />}</For>
                </div>
              </section>
            </Show>
          </div>
        </div>
        <div ref={atBottom} class="shrink-0 px-4 pt-1 pb-3 max-md:pb-1.5 sm:px-6">
          <div class="mx-auto max-w-3xl">
            <starter.Notes input={input} />
            <Show when={project() && browsing()}>
              <div class="mb-1.5">
                <FolderPicker
                  machine={machine()}
                  folder={folder()}
                  fallback={home()}
                  pick={setManualFolder}
                  close={() => setBrowsing(false)}
                />
              </div>
            </Show>
            <div class="@container mb-1.5">
              <div class="flex flex-wrap items-center md:gap-x-0.5">
                <Menu label="Project" side="top" items={projectItems()} class={`${quietMenu} max-w-full min-w-0`}>
                  <ProjectIcon project={project()} size={16} />
                  <span class="truncate font-medium text-ink md:max-w-56">{project()?.name ?? 'Choose a project'}</span>
                  {chevron()}
                </Menu>
                <Show when={project()} fallback={<span class="min-w-0 truncate px-2 text-[13px] text-mute">{missing()}</span>}>
                  <Show when={makes()} fallback={<span class={`${place} px-2 text-mute`}>{where()}</span>}>
                    <Menu label="Machine" side="top" items={machineItems()} class={`${quietMenu} shrink-0`}>
                      {where()}
                      {chevron()}
                    </Menu>
                  </Show>
                  <Menu
                    label="Folder"
                    side="top"
                    title={cwd()}
                    items={folderItems()}
                    class={`${quietMenu} shrink-0 justify-center max-md:min-w-10 @max-[300px]:min-w-8`}
                  >
                    <Folder size={14} class="shrink-0" />
                    <span class="max-w-40 truncate" classList={{ '@max-lg:hidden': cwd() === home() }}>
                      {folderName(cwd())}
                    </span>
                    {chevron()}
                  </Menu>
                </Show>
              </div>
            </div>
            <InputBox
              input={input}
              autofocus
              placeholder="What should the agent do?"
              onSubmit={() => void start()}
              place={dictatedIn}
              left={pickers.mode}
              right={(mic) => (
                <>
                  {pickers.model}
                  {mic}
                  <SendButton label="Start" disabled={!input.hasContent() || !project() || busy()} onClick={start} />
                </>
              )}
            />
          </div>
        </div>
      </Show>
    </div>
  )
}
