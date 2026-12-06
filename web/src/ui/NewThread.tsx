import { For, Show, createEffect, createMemo, createSignal } from 'solid-js'
import { Dynamic } from 'solid-js/web'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Cloud from 'lucide-solid/icons/cloud'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { addPending, call, state } from '../lib/store'
import { InputBox, SendButton, SettingsPickers, uploadThreadFiles, useInput } from './Composer'
import { AgentIcon, Menu, ModalMono, type MenuItem } from './bits'
import { ThreadLine } from './ThreadLine'
import { paired, providerLabel, providerOf } from '../lib/catalog'
import { machineLook, projectMachine } from '../lib/machines'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { Thread } from '../proto/Thread'
import type { Project } from '../proto/Project'

type Target = { key: string; project: Project; machine?: string; label: string; laptop: boolean }

const AGENTS: { id: AgentKind; name: string; hint: string }[] = [
  { id: 'claude', name: 'Claude Code', hint: 'Anthropic' },
  { id: 'antigravity', name: 'Antigravity', hint: 'Google, Gemini' },
]

const lastKey = (a: AgentKind) => (a === 'claude' ? 'corra_last_settings' : `corra_last_settings_${a}`)

const lastMode = (a: AgentKind): string =>
  (JSON.parse(localStorage.getItem(lastKey(a)) ?? 'null') as AgentSettings | null)?.permission_mode ?? 'default'

export function NewThread(props: { project?: string }) {
  const names = createMemo(() => [...new Set(Object.values(state.projects).map((p) => p.name))].sort((a, b) => a.localeCompare(b)))
  const [name, setName] = createSignal<string | undefined>(props.project ?? localStorage.getItem('corra_last_project') ?? undefined)
  createEffect(() => {
    if (props.project) setName(props.project)
  })
  const recent = () => {
    const t = Object.values(state.threads).sort((a, b) => b.updated_at - a.updated_at)[0]
    return t ? state.projects[t.project]?.name : undefined
  }
  const current = () => (name() && names().includes(name()!) ? name()! : (recent() ?? names()[0]))
  const target = createMemo<Target | undefined>(() => {
    const p = Object.values(state.projects).find((x) => x.name === current())
    if (!p) return undefined
    if (providerOf(p.provider)?.creates_machines)
      return { key: `hub:${p.provider}`, project: p, label: `${providerLabel(p.provider)} machine`, laptop: false }
    const m = p.default_machine ? state.machines[p.default_machine] : undefined
    return m ? { key: `hub:${m.id}`, project: p, machine: m.id, label: m.name, laptop: true } : undefined
  })
  const machine = () => {
    const t = target()
    if (!t) return undefined
    return t.laptop ? state.machines[t.machine!] : projectMachine(t.project)
  }
  const [agent, setAgentRaw] = createSignal<AgentKind>(
    localStorage.getItem('corra_last_agent') === 'antigravity' ? 'antigravity' : 'claude',
  )
  const [picked, setPicked] = createSignal<AgentSettings>({})
  const projectPick = (): AgentSettings => {
    const k = target()?.project.picks?.find((x) => x.agent === agent())
    return { ...(k?.model ? { model: k.model } : {}), ...(k?.effort ? { effort: k.effort } : {}) }
  }
  const settings = (): AgentSettings => ({ permission_mode: lastMode(agent()), ...projectPick(), ...picked() })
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

  const start = async () => {
    const t = target()
    if (!input.hasContent() || !t || busy()) return
    setError('')
    setBusy(true)
    try {
      localStorage.setItem('corra_last_project', t.project.name)
      localStorage.setItem('corra_last_agent', agent())
      localStorage.setItem(lastKey(agent()), JSON.stringify({ permission_mode: settings().permission_mode }))
      const pendingFiles = input.files()
      const useFresh = !t.laptop && fresh()
      if (pendingFiles.length) {
        const thread = await call<Thread>({
          op: 'create_thread',
          project: t.project.id,
          agent: agent(),
          machine: useFresh ? undefined : t.machine,
          settings: settings(),
          input: [],
          fresh: useFresh || undefined,
        })
        const saved = await uploadThreadFiles(thread.id, pendingFiles)
        const parts = input.parts(saved)
        addPending(thread.id, parts, false)
        input.clear()
        location.hash = `#/t/${thread.id}`
        await call({
          op: 'send',
          thread: thread.id,
          input: parts,
          queue: false,
          client_id: crypto.randomUUID(),
        })
      } else {
        const parts = input.parts()
        const thread = await call<Thread>({
          op: 'create_thread',
          project: t.project.id,
          agent: agent(),
          machine: useFresh ? undefined : t.machine,
          settings: settings(),
          input: parts,
          fresh: useFresh || undefined,
        })
        addPending(thread.id, parts, false)
        input.clear()
        location.hash = `#/t/${thread.id}`
      }
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  const hasPaired = createMemo(() => Object.values(state.machines).some((m) => paired(m.provider) && m.status === 'connected'))
  const projectItems = createMemo<MenuItem[]>(() => {
    const items: MenuItem[] = names().map((n) => ({ label: n, checked: n === current(), onSelect: () => setName(n) }))
    if (hasPaired())
      items.push(...(items.length ? (['sep'] as MenuItem[]) : []), {
        label: 'Bring in a Claude Code session…',
        onSelect: () => (location.hash = '#/import'),
      })
    items.push({ label: 'New project…', onSelect: () => (location.hash = '#/new-project') })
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
  const ready = () => state.loaded

  const needsYou = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => !t.hidden_at && !t.settled_at && (t.status === 'waiting' || t.status === 'error'))
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const recentHere = createMemo(() => {
    const p = target()?.project
    if (!p) return []
    const shown = new Set(needsYou().map((t) => t.id))
    return Object.values(state.threads)
      .filter((t) => t.project === p.id && !t.hidden_at && !shown.has(t.id))
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 3)
  })

  return (
    <div class="flex min-h-0 flex-1 flex-col md:overflow-y-auto">
      <div class="flex h-14 shrink-0 items-center gap-1 px-2 md:hidden">
        <a href="#/" aria-label="Back to threads" class="flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5">
          <ArrowLeft size={18} />
        </a>
        <h1 class="text-[16px] font-semibold">New thread</h1>
      </div>
      <Show
        when={names().length > 0}
        fallback={
          <Show when={ready()}>
            <div class="m-auto px-4 py-8 text-center">
              <h2 class="text-[20px] font-semibold tracking-tight text-balance">No projects yet</h2>
              <p class="mx-auto mt-2 max-w-sm text-[13.5px] text-mute">Make one from a GitHub repo to start a thread.</p>
              <div class="mt-5 flex justify-center">
                <a class="text-[13px] underline decoration-line underline-offset-4" href="#/new-project">
                  New project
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
                <span class="max-w-40 truncate font-medium">{current()}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
              <Show when={target()} fallback={<span class="text-[12.5px] text-mute">This project has nowhere to run yet.</span>}>
                <span class="flex min-w-0 items-center gap-1.5 text-[13px]">
                  <span class="text-mute max-md:hidden">on</span>
                  <Show
                    when={machine()}
                    fallback={
                      <span class="flex min-w-0 items-center gap-1 text-mute">
                        <Dynamic component={target()!.project.provider === 'modal' ? ModalMono : Cloud} size={14} class="shrink-0" />
                        <span class="truncate">{target()!.label}</span>
                      </span>
                    }
                  >
                    {(m) => (
                      <span class={`flex min-w-0 items-center gap-1 font-medium ${machineLook(m()).tone}`}>
                        <Dynamic component={machineLook(m()).icon} size={14} class="shrink-0" />
                        <span class="truncate">{target()!.laptop ? m().name : machineLook(m()).word}</span>
                      </span>
                    )}
                  </Show>
                </span>
              </Show>
              <Menu
                label="Agent"
                align="end"
                class={`${pill} ml-auto shrink-0`}
                items={AGENTS.map((a) => ({ label: a.name, hint: a.hint, checked: agent() === a.id, onSelect: () => setAgent(a.id) }))}
              >
                <AgentIcon agent={agent()} size={14} />
                <span class="font-medium">{AGENTS.find((a) => a.id === agent())!.name}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
            </div>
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
            <Show when={target()?.project.path}>
              <p class="mt-2 px-1 font-mono text-[11.5px] text-faint">{target()!.project.path}</p>
            </Show>
            <Show when={error()}>
              <div class="mt-3 text-[12.5px] text-bad">{error()}</div>
            </Show>
          </div>
          <div class="space-y-6 max-md:order-1 max-md:min-h-0 max-md:flex-1 max-md:overflow-y-auto max-md:pb-4 md:mt-10">
            <Show when={needsYou().length}>
              <section>
                <h2 class="mb-2 flex items-center gap-2 px-1 text-[13px] font-semibold">
                  Needs you
                  <span class="num rounded-md bg-warn/15 px-1.5 text-[11.5px] font-medium text-warn">{needsYou().length}</span>
                </h2>
                <div class="overflow-hidden rounded-xl border border-line bg-raised">
                  <For each={needsYou()}>{(t) => <ThreadLine t={t} project />}</For>
                </div>
              </section>
            </Show>
            <Show when={recentHere().length}>
              <section>
                <h2 class="mb-2 px-1 text-[13px] font-semibold">Recent in {current()}</h2>
                <div class="overflow-hidden rounded-xl border border-line bg-raised">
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
