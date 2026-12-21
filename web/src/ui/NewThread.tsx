import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Cloud from 'lucide-solid/icons/cloud'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Folder from 'lucide-solid/icons/folder'
import FolderOpen from 'lucide-solid/icons/folder-open'
import CornerLeftUp from 'lucide-solid/icons/corner-left-up'
import { newUuidV7 } from '../lib/conn'
import { addPending, dropPending, restoreDraft, settlePending } from '../lib/feed'
import { call } from '../lib/transport'
import { loaded, state } from '../lib/state'
import { rememberPick } from '../lib/hub'
import { defaultAgent, offers } from '../lib/harness'
import {
  InputBox,
  SendButton,
  SettingsPickers,
  UploadBar,
  cancelUpload,
  giveBack,
  outgoing,
  partsOf,
  showSent,
  upload,
  uploadOf,
  useInput,
} from './Composer'
import { UploadCancelled } from '../lib/upload'
import { AgentIcon, ProjectIcon, ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { ThreadLine } from './ThreadLine'
import { providerLabel, providerOf } from '../lib/catalog'
import { folderBasename, folders, machineLook, projectFolder, projectMachine, recentFolders } from '../lib/machines'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { CallOf } from '../lib/reply'
import type { InputPart } from '../proto/InputPart'
import type { Project } from '../proto/Project'
import { needsYou, toneText } from '../lib/status'
import { prefs } from '../lib/prefs'
import { href } from '../lib/route'
import { go, route } from '../lib/nav'
import { errorText } from '../lib/action'

const [uploading, setUploading] = createSignal<string | null>(null)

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
    const list = projects()
    if (!list.length) return
    setSelectedId(wantedProject(list)?.id)
    setPinned(true)
  })
  createEffect(
    on(
      () => props.project,
      (projectName) => {
        if (!projectName) return
        setWantedName(projectName)
        const found = projects().find((p) => p.name === projectName)
        if (found) {
          setSelectedId(found.id)
          setPinned(true)
        } else if (loaded()) {
          setSelectedId(undefined)
          setPinned(true)
        } else {
          setSelectedId(undefined)
          setPinned(false)
        }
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
  const [browsePath, setBrowsePath] = createSignal('')
  const setManualFolder = (path: string) => {
    setFolder(path)
    const id = project()?.id
    if (id) setManualFolders((folders) => ({ ...folders, [id]: path }))
  }
  createEffect(
    on(
      () => project()?.id,
      (id) => {
        if (!id) {
          setBrowsing(false)
          setBrowsePath('')
          return
        }
        setFolder(manualFolders()[id] ?? prefs.lastFolder(id).get() ?? home())
        setBrowsing(false)
        setBrowsePath('')
      },
    ),
  )
  const [dirList] = createResource(
    () => {
      const m = machine()
      if (!browsing() || !m || m.status !== 'connected') return null
      return { machine: m.id, path: browsePath() }
    },
    async (req) => folders(req.machine, req.path),
  )

  const folderChoices = createMemo(() => (project() ? [home(), ...recentFolders(project()!)].slice(0, 6) : []))

  const [chosen, setAgentRaw] = createSignal<AgentKind>()
  const lastAgent = prefs.lastAgent.get()
  const agent = (): AgentKind => defaultAgent(chosen(), lastAgent, state.harnesses, machine())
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
    return { ...last, ...picked() }
  })
  const setAgent = (a: AgentKind) => {
    setAgentRaw(a)
    setPicked({})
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
    try {
      prefs.lastAgent.set(agent())
      const used = { agent: agent(), settings: settings() }
      const cwd = folder().trim() || home()
      prefs.lastProject.set(p.name)
      prefs.lastFolder(p.id).set(cwd)
      const useFresh = makes() && fresh()
      const createId = newUuidV7()
      const createOpts = (initialInput: InputPart[]): CallOf<'create_thread'> => ({
        op: 'create_thread',
        project: p.id,
        agent: agent(),
        cwd: cwd === home() ? undefined : cwd,
        settings: settings(),
        input: initialInput,
        fresh: useFresh || undefined,
        client_id: createId,
      })
      const sent = input.freeze()
      input.clear(sent)
      if (sent.files.length || sent.images.length) {
        const thread = await call(createOpts([])).catch((e: unknown) => {
          giveBack('new', sent)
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
          giveBack('new', sent)
          throw e
        })
        addPending(thread.id, parts, false, createId)
        go({ kind: 'thread', id: thread.id })
      }
      rememberPick(used.agent, used.settings)
    } catch (e) {
      if (!(e instanceof UploadCancelled)) setError(errorText(e))
    } finally {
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
  const pill =
    'inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint max-md:h-10'
  const pickers = SettingsPickers({
    get settings() {
      return settings()
    },
    get agent() {
      return agent()
    },
    onChange: (s) => setPicked({ ...picked(), ...s }),
  })
  const ready = loaded
  const hasAnyTarget = () => projects().length > 0

  const asking = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => !t.hidden_at && !t.settled_at && needsYou(t.status))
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
    <div class="flex min-h-0 flex-1 flex-col md:overflow-y-auto">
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
                <a class="text-[13px] underline decoration-line underline-offset-4" href={href({ kind: 'settings', page: 'machines' })}>
                  Pair a computer
                </a>
              </div>
            </div>
          </Show>
        }
      >
        <div class="mx-auto flex min-h-0 w-full max-w-2xl flex-1 flex-col px-4 sm:px-6 md:flex-none md:pt-[12vh] md:pb-12">
          <div class="shrink-0 max-md:order-2 max-md:pt-2 max-md:pb-3">
            <div class="mb-3 flex items-center gap-2">
              <Menu label="Project" items={projectItems()} class={pill}>
                <span class="text-mute max-md:hidden">Project</span>
                <ProjectIcon project={project()} size={16} />
                <span class="max-w-40 truncate font-medium">{project()?.name ?? 'Choose a project'}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
              <Show when={project()} fallback={<span class="min-w-0 truncate text-[13px] text-mute">{missing()}</span>}>
                <span class="flex min-w-0 items-center gap-1.5 text-[13px]">
                  <span class="text-mute max-md:hidden">on</span>
                  <ProviderIcon provider={machine()?.provider ?? project()?.provider ?? ''} mono size={14} class="shrink-0 text-mute" />
                  <span class="truncate" classList={{ 'text-mute': !makes() && !machine(), 'max-md:hidden': !!machine() }}>
                    {makes() ? `${providerLabel(project()?.provider)} machine` : (machine()?.name ?? 'no computer')}
                  </span>
                  <Show when={machine()}>
                    {(m) => (
                      <>
                        <span class="text-faint max-md:hidden">·</span>
                        <span class={`shrink-0 ${toneText[machineLook(m()).tone]}`}>{machineLook(m()).word}</span>
                      </>
                    )}
                  </Show>
                </span>
              </Show>
              <Menu
                label="Agent"
                align="end"
                class={`${pill} ml-auto shrink-0`}
                items={agents().map((o) => ({
                  label: o.harness.name,
                  icon: <AgentIcon agent={o.harness.kind} size={14} />,
                  hint: o.harness.vendor,
                  detail: o.note,
                  disabled: !o.ready,
                  checked: agent() === o.harness.kind,
                  onSelect: () => setAgent(o.harness.kind),
                }))}
              >
                <AgentIcon agent={agent()} size={14} />
                <span class="font-medium">{offered()?.harness.name ?? agent()}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
            </div>
            <Show when={project()}>
              {(() => {
                return (
                  <div class="mb-2.5">
                    <div class="flex items-center gap-2 rounded-lg border border-line bg-raised px-2.5 py-1.5">
                      <Folder size={14} class="shrink-0 text-mute" />
                      <input
                        data-ui="input"
                        aria-label="Folder path"
                        class="min-w-0 flex-1 bg-transparent font-mono text-[12.5px] text-ink placeholder:text-faint"
                        placeholder={home()}
                        value={folder()}
                        onInput={(e) => setManualFolder(e.currentTarget.value)}
                      />
                      <Show when={machine()?.status === 'connected'}>
                        <button
                          data-ui="button"
                          type="button"
                          onClick={() => {
                            const next = !browsing()
                            setBrowsing(next)
                            if (next) setBrowsePath(folder().trim() === '~' ? '' : folder().trim())
                          }}
                          class="shrink-0 rounded-md border border-line px-2 py-0.5 text-[12px] text-mute hover:border-faint hover:text-ink"
                        >
                          {browsing() ? 'Close' : 'Browse'}
                        </button>
                      </Show>
                    </div>
                    <Show when={folderChoices().length > 1 && !browsing()}>
                      <div class="mt-1.5 flex flex-wrap items-center gap-1">
                        <For each={folderChoices()}>
                          {(path) => (
                            <button
                              data-ui="button"
                              type="button"
                              title={path}
                              onClick={() => setManualFolder(path)}
                              class="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11.5px]"
                              classList={{
                                'border-accent/40 bg-accent/10 font-medium text-accent': folder().trim() === path,
                                'border-line text-mute hover:border-faint hover:text-ink': folder().trim() !== path,
                              }}
                            >
                              <FolderOpen size={11} class="shrink-0" />
                              <span class="max-w-36 truncate">{folderBasename(path)}</span>
                            </button>
                          )}
                        </For>
                      </div>
                    </Show>
                    <Show when={browsing()}>
                      <div class="mt-1.5 overflow-hidden rounded-lg border border-line bg-raised">
                        <div class="flex items-center gap-2 border-b border-line/60 px-2.5 py-1.5 text-[12px]">
                          <Show when={dirList()?.parent}>
                            {(parent) => (
                              <button
                                data-ui="button"
                                type="button"
                                aria-label="Parent folder"
                                onClick={() => setBrowsePath(parent())}
                                class="flex items-center gap-1 rounded-sm px-1.5 py-0.5 text-mute hover:bg-ink/[0.06] hover:text-ink"
                              >
                                <CornerLeftUp size={12} />
                                Up
                              </button>
                            )}
                          </Show>
                          <span class="min-w-0 flex-1 truncate font-mono text-[11.5px] text-mute">
                            {dirList()?.path ?? (browsePath() || '~')}
                          </span>
                          <Show when={dirList()?.path}>
                            {(cur) => (
                              <button
                                data-ui="button"
                                type="button"
                                onClick={() => {
                                  setManualFolder(cur())
                                  setBrowsing(false)
                                }}
                                class="shrink-0 rounded-md bg-ink/[0.07] px-2 py-0.5 text-[11.5px] font-medium text-ink hover:bg-ink/[0.12]"
                              >
                                Use folder
                              </button>
                            )}
                          </Show>
                        </div>
                        <div class="max-h-44 overflow-y-auto">
                          <Show when={!dirList.loading} fallback={<p class="px-3 py-2 text-[12px] text-faint">Loading folders…</p>}>
                            <Show when={!dirList.error} fallback={<p class="px-3 py-2 text-[12px] text-bad">{errorText(dirList.error)}</p>}>
                              <For
                                each={dirList()?.entries ?? []}
                                fallback={<p class="px-3 py-2 text-[12px] text-faint">No subfolders here.</p>}
                              >
                                {(entry) => (
                                  <div class="flex items-center gap-2 px-2.5 py-1.5 text-[12.5px] hover:bg-ink/[0.03]">
                                    <button
                                      data-ui="button"
                                      type="button"
                                      onClick={() => setBrowsePath(entry.path)}
                                      class="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                                    >
                                      <Folder size={13} class="shrink-0 text-mute" />
                                      <span class="truncate">{entry.name}</span>
                                      <Show when={entry.git}>
                                        <span class="rounded-sm bg-ink/[0.06] px-1 text-[10.5px] text-faint">git</span>
                                      </Show>
                                    </button>
                                    <button
                                      data-ui="button"
                                      type="button"
                                      onClick={() => {
                                        setManualFolder(entry.path)
                                        setBrowsing(false)
                                      }}
                                      class="shrink-0 rounded-sm px-1.5 py-0.5 text-[11.5px] text-mute hover:bg-ink/[0.06] hover:text-ink"
                                    >
                                      Pick
                                    </button>
                                  </div>
                                )}
                              </For>
                            </Show>
                          </Show>
                        </div>
                      </div>
                    </Show>
                  </div>
                )
              })()}
            </Show>
            <InputBox
              input={input}
              autofocus
              placeholder="What should the agent do?"
              onSubmit={() => void start()}
              left={
                <>
                  {pickers.mode}
                  <Show when={makes()}>
                    <button
                      data-ui="button"
                      type="button"
                      aria-pressed={fresh()}
                      title="Start this thread on a fresh temporary cloud machine deleted when the thread is settled or trashed"
                      onClick={() => setFresh(!fresh())}
                      class="inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[12.5px] whitespace-nowrap max-md:h-9"
                      classList={{
                        'border-accent/40 bg-accent/10 font-medium text-accent': fresh(),
                        'border-line text-mute hover:border-faint hover:text-ink': !fresh(),
                      }}
                    >
                      <Cloud size={12} class="shrink-0" />
                      Fresh machine
                    </button>
                  </Show>
                </>
              }
              right={
                <>
                  {pickers.model}
                  <SendButton label="Start" disabled={!input.hasContent() || !project() || busy()} onClick={start} />
                </>
              }
            />
            <Show when={uploadOf(uploading() ?? '')}>
              {(p) => (
                <div class="mt-3">
                  <UploadBar progress={p()} onCancel={() => cancelUpload(uploading()!)} />
                </div>
              )}
            </Show>
            <Show when={error()}>
              <div class="mt-3 text-[12.5px] text-bad">{error()}</div>
            </Show>
          </div>
          <div class="space-y-6 max-md:order-1 max-md:min-h-0 max-md:flex-1 max-md:overflow-y-auto max-md:pb-4 md:mt-10">
            <Show when={asking().length}>
              <section>
                <h2 class="mb-2 flex items-center gap-2 px-1 text-[13px] font-semibold">
                  Needs you
                  <span class="num rounded-md bg-warn/15 px-1.5 py-px text-[11.5px] font-medium text-warn">{asking().length}</span>
                </h2>
                <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
                  <For each={asking()}>{(t) => <ThreadLine t={t} project />}</For>
                </div>
              </section>
            </Show>
            <Show when={recentHere().length}>
              <section>
                <h2 class="mb-2 px-1 text-[13px] font-semibold">Recent in {project()?.name}</h2>
                <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
                  <For each={recentHere()}>{(t) => <ThreadLine t={t} />}</For>
                </div>
              </section>
            </Show>
          </div>
        </div>
      </Show>
    </div>
  )
}
