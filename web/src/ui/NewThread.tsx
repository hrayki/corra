import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Cloud from 'lucide-solid/icons/cloud'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Folder from 'lucide-solid/icons/folder'
import FolderOpen from 'lucide-solid/icons/folder-open'
import CornerLeftUp from 'lucide-solid/icons/corner-left-up'
import { addPending } from '../lib/feed'
import { call, sendsLocally } from '../lib/transport'
import { harnessOf, loaded, state } from '../lib/state'
import { rememberPick } from '../lib/hub'
import { offers } from '../lib/harness'
import { InputBox, SendButton, SettingsPickers, UploadBar, useInput, useUpload } from './Composer'
import { rememberedChoices } from './Pickers'
import { fitPick } from '../lib/choices'
import { UploadCancelled, imageBlob, type Outgoing } from '../lib/upload'
import { AgentIcon, ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { ThreadLine } from './ThreadLine'
import { paired, providerLabel, providerOf } from '../lib/catalog'
import {
  folderBasename,
  folders,
  isPersonalMachine,
  machineLook,
  personalMachineOf,
  projectMachine,
  recentMachineFolders,
} from '../lib/machines'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { CallOf } from '../lib/reply'
import type { InputPart } from '../proto/InputPart'
import type { Project } from '../proto/Project'
import type { Machine } from '../proto/Machine'
import { needsYou, toneText } from '../lib/status'
import { prefs } from '../lib/prefs'
import { href } from '../lib/route'
import { go } from '../lib/nav'
import { errorText } from '../lib/action'

type Target =
  | { kind: 'project'; key: string; project: Project; machine?: string; label: string; laptop: boolean }
  | { kind: 'machine'; key: string; machine: Machine; label: string; laptop: true }

export function NewThread(props: { project?: string; machine?: string }) {
  const projects = createMemo(() =>
    Object.values(state.projects)
      .filter((p) => !p.personal)
      .sort((a, b) => a.name.localeCompare(b.name)),
  )
  const names = createMemo(() => [...new Set(projects().map((p) => p.name))])
  const personalMachines = createMemo(() =>
    Object.values(state.machines)
      .filter(isPersonalMachine)
      .sort((a, b) => Number(b.status === 'connected') - Number(a.status === 'connected') || a.name.localeCompare(b.name)),
  )

  const [pickedMachineId, setPickedMachineId] = createSignal<string | undefined>(props.machine)
  const [name, setName] = createSignal<string | undefined>(props.project ?? prefs.lastProject.get())
  createEffect(() => {
    if (props.machine) {
      setPickedMachineId(props.machine)
    } else if (props.project) {
      setPickedMachineId(undefined)
      setName(props.project)
    }
  })

  const recent = () => {
    const t = Object.values(state.threads).sort((a, b) => b.updated_at - a.updated_at)[0]
    if (!t) return undefined
    const p = state.projects[t.project]
    return p && !p.personal ? p.name : undefined
  }
  const current = () => (name() && names().includes(name()!) ? name()! : (recent() ?? names()[0]))

  const target = createMemo<Target | undefined>(() => {
    const mid = pickedMachineId()
    if (mid) {
      const m = state.machines[mid]
      if (m && isPersonalMachine(m)) return { kind: 'machine', key: `machine:${m.id}`, machine: m, label: m.name, laptop: true }
    }
    const p = projects().find((x) => x.name === current())
    if (p) {
      if (providerOf(p.provider)?.creates_machines)
        return { kind: 'project', key: `hub:${p.provider}`, project: p, label: `${providerLabel(p.provider)} machine`, laptop: false }
      const m = p.default_machine ? state.machines[p.default_machine] : undefined
      return m ? { kind: 'project', key: `hub:${m.id}`, project: p, machine: m.id, label: m.name, laptop: true } : undefined
    }
    const firstPc = personalMachines()[0]
    if (firstPc) return { kind: 'machine', key: `machine:${firstPc.id}`, machine: firstPc, label: firstPc.name, laptop: true }
    return undefined
  })

  const machine = () => {
    const t = target()
    if (!t) return undefined
    if (t.kind === 'machine') return t.machine
    return t.laptop ? state.machines[t.machine!] : projectMachine(t.project)
  }

  const [folder, setFolder] = createSignal('~')
  const [browsing, setBrowsing] = createSignal(false)
  const [browsePath, setBrowsePath] = createSignal('')
  createEffect(
    on(
      () => target()?.key,
      () => {
        const t = target()
        if (t?.kind === 'machine') {
          const recents = recentMachineFolders(t.machine.id)
          const saved = prefs.lastFolder(t.machine.id).get()
          setFolder(saved || recents[0] || '~')
          setBrowsing(false)
          setBrowsePath('')
        } else {
          setBrowsing(false)
        }
      },
    ),
  )

  const [dirList] = createResource(
    () => {
      const t = target()
      if (!browsing() || t?.kind !== 'machine' || t.machine.status !== 'connected') return null
      return { machine: t.machine.id, path: browsePath() }
    },
    async (req) => folders(req.machine, req.path),
  )

  const recentFolders = createMemo(() => {
    const t = target()
    return t?.kind === 'machine' ? recentMachineFolders(t.machine.id).slice(0, 5) : []
  })

  const [chosen, setAgentRaw] = createSignal<AgentKind>()
  const lastAgent = prefs.lastAgent.get()
  const agent = (): AgentKind => chosen() ?? state.harnesses.find((h) => h.kind === lastAgent)?.kind ?? 'claude'
  const agents = createMemo(() => offers(state.harnesses, machine()))
  const offered = () => agents().find((o) => o.harness.kind === agent()) ?? agents()[0]
  const [picked, setPicked] = createSignal<AgentSettings>({})
  const settings = createMemo((): AgentSettings => {
    const { agent: _, ...last } = state.picks[agent()] ?? { agent: agent() }
    return fitPick({ harness: offered()?.harness ?? harnessOf(agent()), settings: { ...last, ...picked() }, ...rememberedChoices(agent()) })
  })
  const setAgent = (a: AgentKind) => {
    setAgentRaw(a)
    setPicked({})
  }
  const [error, setError] = createSignal('')
  const [busy, setBusy] = createSignal(false)
  const [fresh, setFresh] = createSignal(false)
  createEffect(() => {
    if (target()?.laptop) setFresh(false)
  })
  const input = useInput(() => 'new')
  const upload = useUpload()

  const start = async () => {
    const t = target()
    if (!input.hasContent() || !t || busy()) return
    setError('')
    setBusy(true)
    try {
      prefs.lastAgent.set(agent())
      const used = { agent: agent(), settings: settings() }
      const pendingFiles = input.files()
      const createOpts = (initialInput: InputPart[]): CallOf<'create_thread'> => {
        if (t.kind === 'machine') {
          const cwd = folder().trim() || '~'
          prefs.lastFolder(t.machine.id).set(cwd)
          return {
            op: 'create_thread',
            machine: t.machine.id,
            cwd,
            agent: agent(),
            settings: settings(),
            input: initialInput,
          }
        }
        prefs.lastProject.set(t.project.name)
        const useFresh = !t.laptop && fresh()
        return {
          op: 'create_thread',
          project: t.project.id,
          agent: agent(),
          machine: useFresh ? undefined : t.machine,
          settings: settings(),
          input: initialInput,
          fresh: useFresh || undefined,
        }
      }
      if (pendingFiles.length) {
        const thread = await call(createOpts([]))
        const inline = sendsLocally(thread.id)
        const sent = { images: input.images(), files: pendingFiles }
        const outgoing: Outgoing[] = [
          ...(inline ? [] : sent.images.map((im, i) => imageBlob(im.media_type, im.data, i + 1))),
          ...pendingFiles.map((f) => ({ name: f.name, blob: f as Blob, image: false })),
        ]
        const saved = await upload.run(thread.id, outgoing).catch(async (e: unknown) => {
          await call({ op: 'update_thread', thread: thread.id, hidden: true })
            .then(() => call({ op: 'delete_thread', thread: thread.id }))
            .catch(() => {})
          throw e
        })
        const parts = input.parts(saved, inline ? sent.images : [])
        const shown = inline
          ? parts
          : [
              ...sent.images.map((im) => ({ type: 'image' as const, ...im })),
              ...parts.filter((p) => !(p.type === 'file' && p.media_type?.startsWith('image/'))),
            ]
        addPending(thread.id, shown, false)
        input.clear(sent)
        go({ kind: 'thread', id: thread.id })
        await call({
          op: 'send',
          thread: thread.id,
          input: parts,
          queue: false,
          client_id: crypto.randomUUID(),
        })
      } else {
        const parts = input.parts()
        const thread = await call(createOpts(parts))
        addPending(thread.id, parts, false)
        input.clear()
        go({ kind: 'thread', id: thread.id })
      }
      rememberPick(used.agent, used.settings)
    } catch (e) {
      if (!(e instanceof UploadCancelled)) setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  const hasPaired = createMemo(() => Object.values(state.machines).some((m) => paired(m.provider) && m.status === 'connected'))
  const projectItems = createMemo<MenuItem[]>(() => {
    const t = target()
    const items: MenuItem[] = names().map((n) => ({
      label: n,
      checked: t?.kind === 'project' && t.project.name === n,
      onSelect: () => {
        setPickedMachineId(undefined)
        setName(n)
      },
    }))
    const pcs = personalMachines()
    if (pcs.length) {
      if (items.length) items.push('sep')
      for (const m of pcs) {
        items.push({
          label: m.name,
          hint: 'Computer',
          checked: t?.kind === 'machine' && t.machine.id === m.id,
          onSelect: () => setPickedMachineId(m.id),
        })
      }
    }
    if (hasPaired())
      items.push(...(items.length ? (['sep'] as MenuItem[]) : []), {
        label: 'Bring in a Claude Code session…',
        onSelect: () => go({ kind: 'import' }),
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
  const hasAnyTarget = () => names().length > 0 || personalMachines().length > 0

  const asking = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => !t.hidden_at && !t.settled_at && needsYou(t.status))
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const recentHere = createMemo(() => {
    const t = target()
    if (!t) return []
    const shown = new Set(asking().map((x) => x.id))
    return Object.values(state.threads)
      .filter((th) => {
        if (th.hidden_at || shown.has(th.id)) return false
        return t.kind === 'machine' ? personalMachineOf(th)?.id === t.machine.id : th.project === t.project.id
      })
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 3)
  })
  const targetTitle = () => {
    const t = target()
    if (!t) return current() ?? ''
    return t.kind === 'machine' ? t.machine.name : t.project.name
  }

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
              <Menu label={target()?.kind === 'machine' ? 'Computer' : 'Project'} items={projectItems()} class={pill}>
                <span class="text-mute max-md:hidden">{target()?.kind === 'machine' ? 'Computer' : 'Project'}</span>
                <span class="max-w-40 truncate font-medium">{targetTitle()}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
              <Show when={target()} fallback={<span class="text-[12.5px] text-mute">This project has nowhere to run yet.</span>}>
                <span class="flex min-w-0 items-center gap-1.5 text-[13px]">
                  <Show when={target()?.kind === 'project'}>
                    <span class="text-mute max-md:hidden">on</span>
                  </Show>
                  <Show
                    when={machine()}
                    fallback={
                      <Show when={target()?.kind === 'project'}>
                        <span class="flex min-w-0 items-center gap-1 text-mute">
                          <ProviderIcon
                            provider={(target() as Extract<Target, { kind: 'project' }>).project.provider}
                            mono
                            size={14}
                            class="shrink-0"
                          />
                          <span class="truncate">{target()!.label}</span>
                        </span>
                      </Show>
                    }
                  >
                    {(m) => (
                      <span class={`flex min-w-0 items-center gap-1 font-medium ${toneText[machineLook(m()).tone]}`}>
                        <ProviderIcon provider={m().provider} mono size={14} class="shrink-0" />
                        <span class="truncate">
                          {target()!.kind === 'machine' ? machineLook(m()).word : target()!.laptop ? m().name : machineLook(m()).word}
                        </span>
                      </span>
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
            <Show when={target()?.kind === 'machine'}>
              {(() => {
                const m = () => (target() as Extract<Target, { kind: 'machine' }>).machine
                return (
                  <div class="mb-2.5">
                    <div class="flex items-center gap-2 rounded-lg border border-line bg-raised px-2.5 py-1.5">
                      <Folder size={14} class="shrink-0 text-mute" />
                      <input
                        aria-label="Folder path"
                        class="min-w-0 flex-1 bg-transparent font-mono text-[12.5px] text-ink placeholder:text-faint"
                        placeholder="~/projects/my-app"
                        value={folder()}
                        onInput={(e) => setFolder(e.currentTarget.value)}
                      />
                      <Show when={m().status === 'connected'}>
                        <button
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
                    <Show when={recentFolders().length > 0 && !browsing()}>
                      <div class="mt-1.5 flex flex-wrap items-center gap-1">
                        <For each={recentFolders()}>
                          {(path) => (
                            <button
                              type="button"
                              title={path}
                              onClick={() => setFolder(path)}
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
                                type="button"
                                aria-label="Parent folder"
                                onClick={() => setBrowsePath(parent())}
                                class="flex items-center gap-1 rounded px-1.5 py-0.5 text-mute hover:bg-ink/[0.06] hover:text-ink"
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
                                type="button"
                                onClick={() => {
                                  setFolder(cur())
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
                                      type="button"
                                      onClick={() => setBrowsePath(entry.path)}
                                      class="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                                    >
                                      <Folder size={13} class="shrink-0 text-mute" />
                                      <span class="truncate">{entry.name}</span>
                                      <Show when={entry.git}>
                                        <span class="rounded bg-ink/[0.06] px-1 text-[10.5px] text-faint">git</span>
                                      </Show>
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setFolder(entry.path)
                                        setBrowsing(false)
                                      }}
                                      class="shrink-0 rounded px-1.5 py-0.5 text-[11.5px] text-mute hover:bg-ink/[0.06] hover:text-ink"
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
                  <Show when={target() && !target()!.laptop}>
                    <button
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
                  <SendButton label="Start" disabled={!input.hasContent() || !target() || busy()} onClick={start} />
                </>
              }
            />
            <Show when={target()?.kind === 'project' && (target() as Extract<Target, { kind: 'project' }>).project.path}>
              <p class="mt-2 px-1 font-mono text-[11.5px] text-faint">{(target() as Extract<Target, { kind: 'project' }>).project.path}</p>
            </Show>
            <Show when={upload.progress()}>
              {(p) => (
                <div class="mt-3">
                  <UploadBar progress={p()} onCancel={upload.cancel} />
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
                <h2 class="mb-2 px-1 text-[13px] font-semibold">
                  {target()?.kind === 'machine' ? `Recent on ${targetTitle()}` : `Recent in ${targetTitle()}`}
                </h2>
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
