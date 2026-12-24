import { For, Show, createEffect, createMemo, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Cloud from 'lucide-solid/icons/cloud'
import ChevronsUpDown from 'lucide-solid/icons/chevrons-up-down'
import Folder from 'lucide-solid/icons/folder'
import Pencil from 'lucide-solid/icons/pencil'
import X from 'lucide-solid/icons/x'
import { Withdrawn, newUuidV7 } from '../lib/conn'
import { addPending, dropPending, restoreDraft, settlePending } from '../lib/feed'
import { call, waitsForHub, withdraw } from '../lib/transport'
import { liveStatus, loaded, state } from '../lib/state'
import { rememberPick } from '../lib/hub'
import { defaultAgent, offers } from '../lib/harness'
import {
  InputBox,
  SendButton,
  SettingsPickers,
  UploadBar,
  cancelUpload,
  focusComposer,
  giveBack,
  outgoing,
  partsOf,
  showSent,
  upload,
  uploadOf,
  useInput,
  type Sent,
} from './Composer'
import { UploadCancelled } from '../lib/upload'
import { AgentIcon, SeatIcon, ProjectIcon, ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { ThreadLine } from './ThreadLine'
import { FolderPicker } from './FolderPicker'
import { MAIN, seatIn, seatsOf } from '../lib/accounts'
import { IconBtn, quietMenu } from './controls'
import { paired, providerLabel, providerOf } from '../lib/catalog'
import { folderBasename, machineLook, projectFolder, projectMachine, recentFolders } from '../lib/machines'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { CallOf } from '../lib/reply'
import type { InputPart } from '../proto/InputPart'
import type { Project } from '../proto/Project'
import { needsYou, toneText } from '../lib/status'
import { prefs } from '../lib/prefs'
import { holdSending } from '../lib/drafts'
import { href } from '../lib/route'
import { go, route } from '../lib/nav'
import { errorText } from '../lib/action'

const [uploading, setUploading] = createSignal<string | null>(null)
const [making, setMaking] = createSignal<{ id: string; text: string }>()

const keep = (sent: Sent, e: unknown) => {
  if (!(e instanceof Withdrawn) || e.edit) giveBack('new', sent)
  if (e instanceof Withdrawn) focusComposer()
}

export function NewThread(props: { project?: string }) {
  const projects = createMemo(() => Object.values(state.projects).sort((a, b) => a.name.localeCompare(b.name)))
  const [wantedName, setWantedName] = createSignal<string | undefined>(props.project ?? prefs.lastProject.get())
  const [selectedId, setSelectedId] = createSignal<string>()
  const [pinned, setPinned] = createSignal(false)
  const recentProject = () => {
    const t = Object.values(state.threads).sort((a, b) => b.updated_at - a.updated_at)[0]
    return t ? state.projects[t.project] : undefined
  }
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

  const [chosen, setAgentRaw] = createSignal<AgentKind>()
  const lastAgent = prefs.lastAgent.get()
  const hubLogins = () => {
    const m = machine()
    return m && paired(m.provider) && !m.use_hub_logins ? [] : state.logins
  }
  const agent = (): AgentKind => defaultAgent(chosen(), lastAgent, state.harnesses, machine(), hubLogins())
  const agents = createMemo(() => offers(state.harnesses, machine()))
  createEffect(
    on(
      () => [project()?.id, machine()?.id, agents()] as const,
      () => {
        const pick = chosen()
        if (pick && agents().some((o) => o.harness.kind === pick && !o.ready)) {
          setAgentRaw(undefined)
          setPicked({})
        }
      },
    ),
  )
  const offered = () => agents().find((o) => o.harness.kind === agent()) ?? agents()[0]
  const [picked, setPicked] = createSignal<AgentSettings>({})
  const settings = createMemo((): AgentSettings => {
    const { agent: _, ...last } = state.picks[agent()] ?? { agent: agent() }
    const gone = last.account && !state.accounts.some((a) => a.id === last.account)
    return { ...last, ...(gone ? { account: MAIN } : {}), ...picked() }
  })
  const seat = () => seatIn(seatsOf(state.harnesses, state.accounts), agent(), settings())
  const setAgent = (a: AgentKind, account = MAIN) => {
    setAgentRaw(a)
    setPicked({ account })
  }
  const input = useInput(() => 'new')
  const { error, setError } = input
  const [starting, setStarting] = createSignal(false)
  const busy = () => starting() || !!uploading()
  const [fresh, setFresh] = createSignal(false)
  createEffect(() => {
    if (!makes()) setFresh(false)
  })

  const start = async () => {
    const p = project()
    if (!input.hasContent() || !p || busy()) return
    setError('')
    setStarting(true)
    let release = () => {}
    try {
      prefs.lastAgent.set(agent())
      const used = { agent: agent(), settings: settings() }
      const place = cwd()
      prefs.lastProject.set(p.name)
      prefs.lastFolder(p.id).set(place)
      const useFresh = makes() && fresh()
      const createId = newUuidV7()
      const createOpts = (initialInput: InputPart[]): CallOf<'create_thread'> => ({
        op: 'create_thread',
        project: p.id,
        agent: agent(),
        cwd: place === home() ? undefined : place,
        settings: settings(),
        input: initialInput,
        fresh: useFresh || undefined,
        client_id: createId,
      })
      const sent = input.freeze()
      release = holdSending('new', sent.text)
      input.clear(sent)
      setMaking({ id: createId, text: sent.text.trim() || 'Files' })
      if (sent.files.length || sent.images.length) {
        const thread = await call(createOpts([])).catch((e: unknown) => {
          keep(sent, e)
          throw e
        })
        const dropEmpty = () =>
          call({ op: 'update_thread', thread: thread.id, hidden: true })
            .then(() => call({ op: 'delete_thread', thread: thread.id }))
            .catch(() => {})
        setUploading(thread.id)
        const saved = await upload(thread.id, outgoing(sent.images, sent.files))
          .catch(async (e: unknown) => {
            await dropEmpty()
            giveBack('new', sent)
            throw e
          })
          .finally(() => setUploading(null))
        const parts = partsOf(sent.text, [...sent.uploaded, ...saved])
        showSent(sent.images, saved)
        const client = crypto.randomUUID()
        const pending = addPending(thread.id, parts, false, client)
        try {
          const sentReply = await call({
            op: 'send',
            thread: thread.id,
            input: parts,
            queue: false,
            client_id: client,
          })
          settlePending(thread.id, pending, sentReply.queued)
          if (route().kind === 'new') go({ kind: 'thread', id: thread.id })
        } catch (e) {
          dropPending(thread.id, pending)
          if (route().kind === 'new') {
            await dropEmpty()
            giveBack('new', sent, true)
          } else restoreDraft(thread.id, [parts])
          throw e
        }
      } else {
        const parts = partsOf(sent.text, sent.uploaded)
        const thread = await call(createOpts(parts)).catch((e: unknown) => {
          keep(sent, e)
          throw e
        })
        addPending(thread.id, parts, false, createId, true)
        go({ kind: 'thread', id: thread.id })
      }
      rememberPick(used.agent, used.settings)
    } catch (e) {
      if (!(e instanceof UploadCancelled || e instanceof Withdrawn)) setError(errorText(e))
    } finally {
      release()
      setMaking(undefined)
      setStarting(false)
    }
  }

  const awake = createMemo(() => Object.values(state.machines).filter((m) => m.status === 'connected' && !m.ephemeral))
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
    if (awake().length)
      items.push(...(items.length ? (['sep'] as MenuItem[]) : []), {
        label: 'Bring in a session…',
        onSelect: () => {
          const m = machine()
          go({ kind: 'import', machine: m && m.status === 'connected' ? m.id : undefined })
        },
      })
    items.push({ label: 'New project…', onSelect: () => go({ kind: 'new-project' }) })
    return items
  })
  const pickers = SettingsPickers({
    get settings() {
      return settings()
    },
    get agent() {
      return agent()
    },
    get harness() {
      return offered()?.harness
    },
    get machine() {
      return machine()
    },
    onChange: (s) => setPicked({ ...picked(), ...s }),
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
      .filter((th) => !th.hidden_at && !shown.has(th.id) && th.project === p.id)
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
            <div class="m-auto px-4 py-8 text-center">
              <h2 class="text-[20px] font-semibold tracking-tight text-balance">No projects yet</h2>
              <p class="mx-auto mt-2 max-w-sm text-[13.5px] text-mute">
                Make a project from a GitHub repo or pair a computer in Settings to start a thread.
              </p>
              <div class="mt-5 flex justify-center gap-5">
                <a class="text-[13px] underline decoration-line underline-offset-4" href={href({ kind: 'new-project' })}>
                  New project
                </a>
                <a
                  class="text-[13px] underline decoration-line underline-offset-4"
                  href={href({ kind: 'settings', page: 'machines', pair: true })}
                >
                  Pair a computer
                </a>
              </div>
            </div>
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
        <div class="shrink-0 px-4 pt-1 pb-3 max-md:pb-1.5 sm:px-6">
          <div class="mx-auto max-w-3xl">
            <Show when={error()}>
              <div class="mb-2 text-[12.5px] text-bad">{error()}</div>
            </Show>
            <Show when={uploadOf(uploading() ?? '')}>
              {(p) => <UploadBar progress={p()} onCancel={() => cancelUpload(uploading()!)} />}
            </Show>
            <Show when={waitsForHub(making()?.id ?? '')}>
              <div role="status" class="mb-1.5 flex items-center gap-1 rounded-xl border border-line bg-panel py-1 pr-1 pl-3 text-[13px]">
                <span class="min-w-0 flex-1 py-0.5">
                  <span class="block truncate">{making()?.text}</span>
                  <span class="block text-[11.5px] text-faint">Starts when the hub is back</span>
                </span>
                <IconBtn label="Edit" class="max-md:size-10" onClick={() => withdraw(making()!.id, true)}>
                  <Pencil size={13} />
                </IconBtn>
                <IconBtn label="Remove" class="max-md:size-10" onClick={() => withdraw(making()!.id, false)}>
                  <X size={14} />
                </IconBtn>
              </div>
            </Show>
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
                <Menu
                  label="Agent"
                  side="top"
                  align="end"
                  class={`${quietMenu} ml-auto shrink-0`}
                  items={agents().flatMap((o) => [
                    {
                      label: o.harness.name,
                      icon: <AgentIcon agent={o.harness.kind} size={14} />,
                      hint: o.harness.vendor,
                      detail:
                        o.note ??
                        (o.harness.works_without_login && !hubLogins().includes(o.harness.kind)
                          ? 'Free models without a login'
                          : undefined),
                      disabled: !o.ready,
                      checked: agent() === o.harness.kind && seat().account === MAIN,
                      onSelect: () => setAgent(o.harness.kind),
                    },
                    ...state.accounts
                      .filter((a) => a.agent === o.harness.kind)
                      .map((a) => ({
                        label: a.name,
                        icon: <SeatIcon agent={a.agent} name={a.name} size={14} />,
                        hint: o.harness.name,
                        disabled: !o.ready || !a.ready,
                        checked: seat().account === a.id,
                        onSelect: () => setAgent(a.agent, a.id),
                      })),
                  ])}
                >
                  <span classList={{ 'mr-1': !!seat().name }}>
                    <SeatIcon agent={agent()} name={seat().name} size={14} />
                  </span>
                  {seat().name ? seat().label : (offered()?.harness.name ?? agent())}
                  {chevron()}
                </Menu>
              </div>
            </div>
            <InputBox
              input={input}
              autofocus
              placeholder="What should the agent do?"
              onSubmit={() => void start()}
              left={pickers.mode}
              right={
                <>
                  {pickers.model}
                  <SendButton label="Start" disabled={!input.hasContent() || !project() || busy()} onClick={start} />
                </>
              }
            />
          </div>
        </div>
      </Show>
    </div>
  )
}
