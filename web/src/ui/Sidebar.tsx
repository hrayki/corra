import { For, Show, createEffect, createMemo, createSignal, onCleanup, untrack, type JSX } from 'solid-js'
import Plus from 'lucide-solid/icons/plus'
import SquarePen from 'lucide-solid/icons/square-pen'
import PanelLeftClose from 'lucide-solid/icons/panel-left-close'
import Settings from 'lucide-solid/icons/settings'
import Search from 'lucide-solid/icons/search'
import KeyRound from 'lucide-solid/icons/key-round'
import ChevronUp from 'lucide-solid/icons/chevron-up'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Pin from 'lucide-solid/icons/pin'
import ArrowBigUp from 'lucide-solid/icons/arrow-big-up'
import FolderPlus from 'lucide-solid/icons/folder-plus'
import SlidersHorizontal from 'lucide-solid/icons/sliders-horizontal'
import ChartColumn from 'lucide-solid/icons/chart-column'
import { hubDown, liveStatus, loaded, state } from '../lib/store'
import { hubConfigured, localConnected } from '../lib/desktop'
import { pushToast, setPaletteOpen } from '../lib/toast'
import type { Thread } from '../proto/Thread'
import type { Machine } from '../proto/Machine'
import { AgentIcon, ProviderIcon, StatusMark, openContextMenu, statusTone, statusWord } from './bits'
import { UsageMeter } from './UsagePopover'
import { UpdateButton } from './UpdateButton'
import { threadActions } from './actions'
import { ago } from '../lib/format'
import { route } from '../lib/route'
import { isLooking, markSeen, unread } from '../lib/seen'
import { limitedNow } from '../lib/usage'
import { toggleSidebar } from '../lib/layout'
import { AGENT_NAMES } from '../lib/choices'
import { mostUrgent, needsYou, shownStatus, type Shown } from '../lib/status'
import { paired, providerLabel } from '../lib/catalog'
import { hints, jumpKeys, jumpNeedsShift } from '../lib/jump'
import { lastSentBy } from '../lib/order'
import { waitingWord } from '../lib/now'
import { isPersonalMachine, machineLook, personalMachineOf, projectMachine, threadFolderLabel } from '../lib/machines'
import { nestWorkers, swarmMark, swarmTally } from '../lib/swarm'

const FOLDED = 'corra:sidebar-folded'
const SWARMS = 'corra:sidebar-swarms'
const SHOWN = 6

const headBtn = 'flex size-9 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/[0.06] hover:text-ink'

export function Sidebar() {
  const [q, setQ] = createSignal('')
  const [settledOpen, setSettledOpen] = createSignal(false)
  const [more, setMore] = createSignal<Record<string, boolean>>({})
  const [folded, setFoldedRaw] = createSignal<Record<string, boolean>>(JSON.parse(localStorage.getItem(FOLDED) ?? '{}'))
  const setFolded = (f: (old: Record<string, boolean>) => Record<string, boolean>) => {
    const next = f(folded())
    setFoldedRaw(next)
    localStorage.setItem(FOLDED, JSON.stringify(next))
  }
  const [swarmsOpen, setSwarmsOpenRaw] = createSignal<Record<string, boolean>>(JSON.parse(localStorage.getItem(SWARMS) ?? '{}'))
  const toggleSwarm = (id: string) => {
    const next = { ...swarmsOpen(), [id]: !swarmsOpen()[id] }
    if (!next[id]) delete next[id]
    setSwarmsOpenRaw(next)
    localStorage.setItem(SWARMS, JSON.stringify(next))
  }
  const current = () => {
    const r = route()
    return r.kind === 'thread' ? r.id : undefined
  }
  const threads = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return Object.values(state.threads).filter((t) => !t.hidden_at && (!needle || t.title.toLowerCase().includes(needle)))
  })
  const projectName = (t: Thread) => state.projects[t.project]?.name ?? 'Other'
  const rowBadge = (t: Thread) => {
    const pm = personalMachineOf(t)
    if (!pm) return projectName(t)
    const folder = threadFolderLabel(t, projectName(t))
    return folder && folder !== pm.name ? `${pm.name} · ${folder}` : pm.name
  }
  const groupKeyOf = (t: Thread) => {
    const pm = personalMachineOf(t)
    return pm ? `machine:${pm.id}` : `project:${projectName(t)}`
  }
  createEffect(() => {
    const id = current()
    const t = id ? state.threads[id] : undefined
    if (!t || t.status !== 'idle' || !isLooking() || !t.last_reply_seq) return
    untrack(() => markSeen(t))
  })
  const shown = (t: Thread) => shownStatus(liveStatus(t), unread(t), t.id === current())
  const pinned = createMemo(() =>
    threads()
      .filter((t) => t.pinned_at)
      .sort((a, b) => (b.pinned_at ?? 0) - (a.pinned_at ?? 0) || b.created_at - a.created_at),
  )
  const lastSent = createMemo(() => lastSentBy(Object.values(state.threads), state.sent, groupKeyOf))
  const nest = createMemo(() => nestWorkers(threads().filter((t) => !t.pinned_at && !t.settled_at)))
  const workersOf = (t: Thread) => nest().workers.get(t.id) ?? []
  const swarmShown = (t: Thread) => !!swarmsOpen()[t.id] || workersOf(t).some((w) => w.id === current())
  const groups = createMemo(() => {
    const byProject = new Map<string, Thread[]>()
    const byMachine = new Map<string, Thread[]>()
    for (const t of threads()) {
      if (t.pinned_at || t.settled_at || nest().nested.has(t.id)) continue
      const pm = personalMachineOf(t)
      if (pm) {
        const list = byMachine.get(pm.id)
        if (list) list.push(t)
        else byMachine.set(pm.id, [t])
      } else {
        const name = projectName(t)
        const list = byProject.get(name)
        if (list) list.push(t)
        else byProject.set(name, [t])
      }
    }
    if (!q().trim()) {
      for (const m of Object.values(state.machines)) {
        if (isPersonalMachine(m) && m.status === 'connected' && !byMachine.has(m.id)) {
          byMachine.set(m.id, [])
        }
      }
    }
    const own = (t: Thread) => needsYou(shown(t)) || t.id === current()
    const keep = (t: Thread) => own(t) || workersOf(t).some(own)
    const flagOf = (open: Thread[]) => mostUrgent(open.flatMap((t) => [t, ...workersOf(t)]).map(shown))
    const projectGroups = [...byProject.entries()].map(([name, open]) => {
      open.sort((a, b) => b.created_at - a.created_at || a.id.localeCompare(b.id))
      return {
        key: `project:${name}`,
        foldKey: name,
        kind: 'project' as const,
        name,
        machineId: undefined as string | undefined,
        keep,
        flag: flagOf(open),
        open,
        hasCurrent: open.some((t) => t.id === current() || workersOf(t).some((w) => w.id === current())),
      }
    })
    const machineGroups = [...byMachine.entries()]
      .map(([id, open]) => {
        const m = state.machines[id]
        if (!m) return undefined
        open.sort((a, b) => b.created_at - a.created_at || a.id.localeCompare(b.id))
        return {
          key: `machine:${id}`,
          foldKey: `machine:${id}`,
          kind: 'machine' as const,
          name: m.name,
          machineId: id,
          keep,
          flag: open.length ? flagOf(open) : undefined,
          open,
          hasCurrent: open.some((t) => t.id === current() || workersOf(t).some((w) => w.id === current())),
        }
      })
      .filter((x): x is NonNullable<typeof x> => !!x)
    return [...projectGroups, ...machineGroups].sort(
      (a, b) => (lastSent().get(b.key) ?? 0) - (lastSent().get(a.key) ?? 0) || a.name.localeCompare(b.name),
    )
  })
  const settled = createMemo(() =>
    threads()
      .filter((t) => t.settled_at && !t.pinned_at)
      .sort((a, b) => (b.settled_at ?? b.updated_at) - (a.settled_at ?? a.updated_at) || b.created_at - a.created_at),
  )
  const listedOf = (g: { foldKey: string; open: Thread[]; keep: (t: Thread) => boolean }) =>
    more()[g.foldKey] ? g.open : g.open.filter((t, i) => i < SHOWN || g.keep(t))
  const order = createMemo(() =>
    [...pinned(), ...groups().flatMap((g) => (folded()[g.foldKey] ? [] : listedOf(g)))].slice(0, 9).map((t) => t.id),
  )
  const num = (t: Thread) => order().indexOf(t.id) + 1 || undefined
  onCleanup(jumpKeys(order, (id) => (location.hash = `#/t/${id}`)))
  const hubProject = (name: string) => Object.values(state.projects).find((p) => p.name === name)
  const empty = () => loaded() && pinned().length === 0 && groups().length === 0
  return (
    <aside class="flex h-full w-full flex-col bg-panel">
      <div class="flex h-14 shrink-0 items-center gap-1 px-2.5">
        <a href="#/" aria-label="Corra" class="flex h-9 items-center rounded-lg px-1.5">
          <img src="/favicon.svg" alt="" class="size-6" />
        </a>
        <UsageMeter />
        <a
          href="#/usage"
          aria-label="Usage stats"
          title="Usage stats"
          class={headBtn}
          classList={{ 'bg-ink/[0.07] text-ink': route().kind === 'usage' }}
          aria-current={route().kind === 'usage' ? 'page' : undefined}
        >
          <ChartColumn size={17} />
        </a>
        <div class="flex-1" />
        <a href="#/new-project" aria-label="New project" title="New project" class={headBtn}>
          <FolderPlus size={17} />
        </a>
        <a href="#/new" aria-label="New thread" title="New thread" class={headBtn}>
          <SquarePen size={17} />
        </a>
      </div>
      <div class="px-3 pb-2.5">
        <div class="flex h-9 items-center gap-2 rounded-lg bg-ink/[0.045] px-2.5 text-mute focus-within:bg-ink/[0.075]">
          <Search size={14} />
          <input
            aria-label="Find a thread"
            class="min-w-0 flex-1 bg-transparent text-[13.5px] text-ink placeholder:text-faint"
            placeholder="Find a thread"
            value={q()}
            onInput={(e) => setQ(e.currentTarget.value)}
          />
          <button
            type="button"
            aria-label="Open quick switcher"
            title="Quick switcher (Ctrl+K)"
            onClick={() => setPaletteOpen(true)}
            class="shrink-0 rounded border border-line/80 bg-raised/70 px-1.5 py-px font-mono text-[11px] text-faint hover:border-faint hover:text-ink max-md:hidden"
          >
            ⌘K
          </button>
        </div>
      </div>
      <nav
        class="min-h-0 space-y-2 overflow-y-auto px-2.5 pt-1 pb-4"
        classList={{ 'flex-1': !settledOpen(), 'shrink grow-0': settledOpen() }}
      >
        <Show when={pinned().length}>
          <Block title="Pinned" side={<Pin size={13} class="text-faint" />}>
            <For each={pinned()}>{(t) => <Row t={t} active={current() === t.id} project={rowBadge(t)} num={num(t)} />}</For>
          </Block>
        </Show>
        <For each={groups()}>
          {(g) => {
            const open = () => !folded()[g.foldKey]
            const listed = () => listedOf(g)
            const hidden = () => g.open.length - listed().length
            const p = () => (g.kind === 'project' ? hubProject(g.name) : undefined)
            const machine = () =>
              g.kind === 'machine' && g.machineId ? state.machines[g.machineId] : p() ? projectMachine(p()!) : undefined
            const newHref = () =>
              g.kind === 'machine' && g.machineId ? `#/new-machine/${g.machineId}` : `#/new/${encodeURIComponent(g.name)}`
            const onProjectPage = () => {
              const r = route()
              return r.kind === 'project' && r.id === p()?.id
            }
            return (
              <Block
                title={g.name}
                folded={!open()}
                activeCollapsed={onProjectPage() || (!open() && g.hasCurrent)}
                count={open() ? undefined : g.open.length}
                flag={open() ? undefined : g.flag}
                onFold={() => setFolded((f) => ({ ...f, [g.foldKey]: !f[g.foldKey] }))}
                newHref={newHref()}
                settingsHref={p() ? `#/project/${p()!.id}` : undefined}
                trusted={!!p()?.trusted}
                side={<Show when={machine()}>{(m) => <MachineTag m={m()} showStatus={g.kind === 'machine'} />}</Show>}
              >
                <Show when={open()}>
                  <For
                    each={listed()}
                    fallback={
                      <Show when={g.kind === 'machine'}>
                        <a href={newHref()} class="block px-3 py-2 text-[12.5px] text-faint hover:bg-ink/[0.03] hover:text-ink">
                          Start a thread in any folder…
                        </a>
                      </Show>
                    }
                  >
                    {(t) => (
                      <Show
                        when={workersOf(t).length > 0}
                        fallback={
                          <Row
                            t={t}
                            active={current() === t.id}
                            project={g.kind === 'machine' ? threadFolderLabel(t, projectName(t)) : undefined}
                            num={num(t)}
                          />
                        }
                      >
                        <div class="relative border-t border-line/60 first:border-t-0">
                          <Row
                            t={t}
                            active={current() === t.id}
                            project={g.kind === 'machine' ? threadFolderLabel(t, projectName(t)) : undefined}
                            num={num(t)}
                            aside
                          />
                          <SwarmToggle workers={workersOf(t)} shown={shown} open={swarmShown(t)} onToggle={() => toggleSwarm(t.id)} />
                        </div>
                        <Show when={swarmShown(t)}>
                          <For each={workersOf(t)}>{(w) => <Row t={w} active={current() === w.id} project={w.worker!.role} nested />}</For>
                        </Show>
                      </Show>
                    )}
                  </For>
                  <Show when={hidden() > 0 || more()[g.foldKey]}>
                    <button
                      class="flex h-8 w-full items-center border-t border-line/60 px-3 text-[12.5px] text-mute hover:text-ink max-md:h-10"
                      onClick={() => setMore((m) => ({ ...m, [g.foldKey]: !m[g.foldKey] }))}
                    >
                      {more()[g.foldKey] ? 'Show fewer' : `Show ${hidden()} more`}
                    </button>
                  </Show>
                </Show>
              </Block>
            )
          }}
        </For>
        <Show when={empty()}>
          <p class="px-2.5 py-6 text-[13.5px] leading-relaxed text-mute">
            {q().trim() ? 'No matching threads.' : 'No active threads yet. Start one and it shows up here.'}
          </p>
        </Show>
      </nav>
      <Show when={settledOpen()}>
        <div class="flex min-h-44 flex-1 flex-col justify-end overflow-hidden border-t border-line">
          <div class="min-h-0 overflow-y-auto px-2.5 py-2.5">
            <Show when={settled().length} fallback={<p class="px-2.5 py-1.5 text-[13px] text-faint">Nothing settled.</p>}>
              <div class={block}>
                <For each={settled()}>{(t) => <Row t={t} active={current() === t.id} project={rowBadge(t)} />}</For>
              </div>
            </Show>
          </div>
        </div>
      </Show>
      <div class="flex h-[52px] shrink-0 items-center gap-1 border-t border-line px-2.5">
        <button
          class={`${headBtn} max-md:hidden`}
          aria-label="Hide the sidebar"
          title="Hide the sidebar (Ctrl+B)"
          onClick={() => toggleSidebar(true)}
        >
          <PanelLeftClose size={17} />
        </button>
        <div class="flex flex-1 justify-center">
          <Show when={settled().length}>
            <button
              class="flex h-8 items-center gap-1.5 rounded-lg px-2.5 text-[13px] text-mute hover:bg-ink/[0.06] hover:text-ink"
              classList={{ 'bg-ink/[0.07] text-ink': settledOpen() }}
              aria-expanded={settledOpen()}
              onClick={() => setSettledOpen(!settledOpen())}
            >
              Settled <span class="num text-faint">{settled().length}</span>
              <ChevronUp size={13.5} class="transition-transform duration-100" classList={{ 'rotate-180': settledOpen() }} />
            </button>
          </Show>
        </div>
        <UpdateButton />
        <HubBadge />
        <a
          href="#/settings"
          aria-label="Settings"
          title="Settings"
          class={headBtn}
          classList={{ 'bg-ink/[0.07] text-ink': route().kind === 'settings' }}
        >
          <Settings size={17} />
        </a>
      </div>
    </aside>
  )
}

function HubBadge() {
  return (
    <Show when={hubDown()}>
      <Show
        when={localConnected()}
        fallback={
          <Show when={hubConfigured()}>
            <a href="#/settings" class="flex h-8 items-center gap-1.5 rounded-lg px-2 text-[12.5px] text-faint hover:text-mute">
              <span class="size-1.5 rounded-full bg-warn" />
              Reconnecting
            </a>
          </Show>
        }
      >
        <a
          href="#/settings"
          title={hubConfigured() ? 'Hub offline · local computer active' : 'Local computer active'}
          class="flex h-8 items-center gap-1.5 rounded-lg px-2 text-[12.5px] text-mute hover:text-ink"
        >
          <span class="size-1.5 rounded-full bg-ok" />
          Local
        </a>
      </Show>
    </Show>
  )
}

const block = 'overflow-hidden rounded-xl border border-line bg-raised'

const hoverBtn =
  'flex size-[26px] shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/[0.06] hover:text-ink max-md:size-11'

function MachineTag(props: { m: Machine; showStatus?: boolean }) {
  const laptop = () => paired(props.m.provider)
  const look = () => machineLook(props.m)
  const tip = () => `${laptop() ? props.m.name : `${providerLabel(props.m.provider)} machine`}: ${look().word}`
  return (
    <span class={`flex min-w-[13px] items-center gap-1 overflow-hidden text-[11.5px] font-medium ${look().tone}`} title={tip()}>
      <ProviderIcon provider={props.m.provider} mono size={13} class="shrink-0" />
      <span class="truncate">{laptop() && !props.showStatus ? props.m.name : look().word}</span>
    </span>
  )
}

function Block(props: {
  title: string
  side?: JSX.Element
  folded?: boolean
  activeCollapsed?: boolean
  count?: number
  onFold?: () => void
  newHref?: string
  settingsHref?: string
  trusted?: boolean
  flag?: Shown
  children: JSX.Element
}) {
  const actions = () => !!props.settingsHref || !!props.newHref
  const buttons = () => (
    <>
      <Show when={props.settingsHref}>
        <a href={props.settingsHref} aria-label={`${props.title}'s settings`} title={`${props.title}'s settings`} class={hoverBtn}>
          <SlidersHorizontal size={13} />
        </a>
      </Show>
      <Show when={props.newHref}>
        <a href={props.newHref} aria-label={`New thread in ${props.title}`} title={`New thread in ${props.title}`} class={hoverBtn}>
          <Plus size={14} />
        </a>
      </Show>
    </>
  )
  const heading = () => (
    <>
      <span class="min-w-0 truncate text-[13px] font-semibold tracking-[-0.005em] text-ink">{props.title}</span>
      <Show when={props.trusted}>
        <span class="flex shrink-0 text-warn" title="Manager: the hub's own keys, every repo, and the tools that manage corra">
          <KeyRound size={12} aria-hidden="true" />
          <span class="sr-only">Manager</span>
        </span>
      </Show>
      <Show when={props.flag && FLAG[props.flag]}>
        {(label) => (
          <span class="flex shrink-0" title={label()}>
            <StatusMark status={props.flag!} class="-mx-[2px]" />
            <span class="sr-only">{label()}</span>
          </span>
        )}
      </Show>
      <Show when={props.count !== undefined}>
        <span class="num shrink-0 text-[11.5px] text-faint">{props.count}</span>
      </Show>
    </>
  )
  return (
    <section class={block}>
      <div
        class="group flex h-9 items-center gap-1.5 pr-1 pl-3 max-md:h-11"
        classList={{ 'border-b border-line/60': !props.folded, 'bg-ink/[0.045]': !!props.activeCollapsed }}
      >
        <button
          class="flex h-full min-w-0 flex-auto items-center gap-1.5 text-left"
          aria-expanded={props.onFold ? !props.folded : undefined}
          disabled={!props.onFold}
          onClick={() => props.onFold?.()}
        >
          {heading()}
        </button>
        <div class="grid min-w-14 shrink-[4] items-center justify-items-end *:col-start-1 *:row-start-1 max-md:min-w-[13px]">
          <Show when={props.side}>
            <div
              class="flex min-w-[13px] max-w-full md:pr-2"
              classList={{
                'md:group-hover:pointer-events-none md:group-hover:opacity-0 md:group-has-[:focus-visible]:pointer-events-none md:group-has-[:focus-visible]:opacity-0':
                  actions(),
              }}
            >
              {props.side}
            </div>
          </Show>
          <Show when={actions()}>
            <div class="relative z-10 flex shrink-0 gap-1 opacity-0 group-hover:opacity-100 group-has-[:focus-visible]:opacity-100 max-md:hidden">
              {buttons()}
            </div>
          </Show>
        </div>
        <Show when={actions()}>
          <div class="flex shrink-0 md:hidden">{buttons()}</div>
        </Show>
      </div>
      <div>{props.children}</div>
    </section>
  )
}

const FLAG: Partial<Record<Shown, string>> = {
  waiting: 'A thread here needs you',
  error: 'A thread here failed',
  done: 'A thread here is done',
}

function SwarmToggle(props: { workers: Thread[]; shown: (t: Thread) => Shown; open: boolean; onToggle: () => void }) {
  const states = () => props.workers.map(props.shown)
  const n = () => props.workers.length
  const what = () => `${n()} ${n() === 1 ? 'worker' : 'workers'}`
  return (
    <button
      type="button"
      class="absolute top-1.5 right-1.5 flex h-6 items-center gap-1 rounded-md px-1.5 text-[11.5px] text-mute hover:bg-ink/[0.06] hover:text-ink max-md:top-0.5 max-md:h-10 max-md:px-2.5"
      aria-expanded={props.open}
      aria-label={`${props.open ? 'Hide' : 'Show'} ${what()}`}
      title={`${what()}: ${swarmTally(states())}`}
      onClick={props.onToggle}
    >
      <StatusMark status={swarmMark(states())} class="-mx-[2px]" />
      <span class="num">{n()}</span>
      <ChevronDown size={13} class="transition-transform duration-100" classList={{ '-rotate-90': !props.open }} />
    </button>
  )
}

function Row(props: { t: Thread; active: boolean; project?: string; num?: number; aside?: boolean; nested?: boolean }) {
  const shown = () => shownStatus(liveStatus(props.t), unread(props.t), props.active)
  const word = () =>
    shown() === 'error' && limitedNow(state.usage[props.t.agent])
      ? 'Limited'
      : shown() === 'background'
        ? waitingWord(props.t)
        : statusWord[shown()]
  const strong = () => shown() === 'waiting' || shown() === 'done'
  return (
    <a
      href={`#/t/${props.t.id}`}
      onContextMenu={(e) =>
        openContextMenu(
          e,
          threadActions(props.t, (m) => pushToast(m)),
        )
      }
      aria-current={props.active ? 'page' : undefined}
      class="group/card flex min-w-0 flex-col gap-0.5 border-t border-line/60 py-2 pr-3 transition-colors duration-100 first:border-t-0 max-md:py-3"
      classList={{
        'bg-ink/[0.045]': props.active,
        'hover:bg-ink/[0.03]': !props.active,
        'pl-3': !props.nested,
        'relative pl-7 before:absolute before:inset-y-0 before:left-4 before:w-px before:bg-line': !!props.nested,
      }}
      title={props.project ? `${props.t.title} · ${props.project}` : undefined}
    >
      <span
        class="truncate text-[14px] leading-5 transition-colors duration-100"
        classList={{
          'pr-12': !!props.aside,
          'text-faint group-hover/card:text-mute': !!props.t.settled_at && !props.active,
          'font-medium text-ink': strong() || props.active,
          'text-ink/80 group-hover/card:text-ink': !props.t.settled_at && !strong() && !props.active,
        }}
      >
        {props.t.title}
      </span>
      <span class="flex h-[18px] min-w-0 items-center gap-1.5 text-[12px] text-mute">
        <AgentIcon agent={props.t.agent} size={13} title={AGENT_NAMES[props.t.agent]} />
        <Show when={word()}>
          <span class="inline-flex shrink-0 items-center gap-1">
            <StatusMark status={shown()} class="-mx-[2px]" />
            <span class={`font-medium ${statusTone[shown()]}`}>{word()}</span>
          </span>
        </Show>
        <Show when={props.project}>
          <span class="min-w-0 truncate text-faint">{props.project}</span>
        </Show>
        <Show
          when={hints() && props.num}
          fallback={<span class="num ml-auto shrink-0 text-[12px] text-mute">{ago(props.t.updated_at)}</span>}
        >
          <kbd
            class="num ml-auto flex h-[18px] min-w-[18px] shrink-0 items-center justify-center rounded border border-line bg-raised px-1 font-mono text-[11px] text-ink shadow-[0_1px_0_var(--line)]"
            title={jumpNeedsShift() ? `Ctrl+Shift+${props.num}` : `Ctrl+${props.num}`}
          >
            <Show when={hints() === 'ctrl' && jumpNeedsShift()}>
              <ArrowBigUp size={11} class="mr-px text-mute" aria-label="Shift" />
            </Show>
            {props.num}
          </kbd>
        </Show>
      </span>
    </a>
  )
}
