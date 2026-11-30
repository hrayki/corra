import { For, Show, createEffect, createMemo, createSignal, type JSX } from 'solid-js'
import Plus from 'lucide-solid/icons/plus'
import SquarePen from 'lucide-solid/icons/square-pen'
import PanelLeftClose from 'lucide-solid/icons/panel-left-close'
import Settings from 'lucide-solid/icons/settings'
import Search from 'lucide-solid/icons/search'
import Cloud from 'lucide-solid/icons/cloud'
import KeyRound from 'lucide-solid/icons/key-round'
import Laptop from 'lucide-solid/icons/laptop'
import ChevronUp from 'lucide-solid/icons/chevron-up'
import Pin from 'lucide-solid/icons/pin'
import FolderPlus from 'lucide-solid/icons/folder-plus'
import SlidersHorizontal from 'lucide-solid/icons/sliders-horizontal'
import { state } from '../lib/store'
import { pushToast, setPaletteOpen } from '../lib/toast'
import type { Thread } from '../proto/Thread'
import type { Machine } from '../proto/Machine'
import { AgentIcon, StatusMark, openContextMenu, statusWord } from './bits'
import { UsageMeter } from './UsagePopover'
import { threadActions } from './actions'
import { ago } from '../lib/format'
import { route } from '../lib/route'
import { knowThreads, markSeen, unread } from '../lib/seen'
import { limitedNow } from '../lib/usage'
import { toggleSidebar } from '../lib/layout'
import { AGENT_NAMES } from '../lib/choices'
import { mostUrgent, needsYou, shownStatus, type Shown } from '../lib/status'
import { paired, providerLabel } from '../lib/catalog'
import { machineWord, projectMachine } from '../lib/machines'

const FOLDED = 'corra:sidebar-folded'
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
  const current = () => {
    const r = route()
    return r.kind === 'thread' ? r.id : undefined
  }
  const threads = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return Object.values(state.threads).filter((t) => !t.hidden_at && (!needle || t.title.toLowerCase().includes(needle)))
  })
  const projectName = (t: Thread) => state.projects[t.project]?.name ?? 'Other'
  createEffect(() => knowThreads(Object.values(state.threads)))
  createEffect(() => {
    const t = current() ? state.threads[current()!] : undefined
    if (t && t.status === 'idle') markSeen(t.id, t.last_seq)
  })
  const shown = (t: Thread) => shownStatus(t.status, unread(t), t.id === current())
  const pinned = createMemo(() =>
    threads()
      .filter((t) => t.pinned_at)
      .sort((a, b) => (b.pinned_at ?? 0) - (a.pinned_at ?? 0) || b.created_at - a.created_at),
  )
  const groups = createMemo(() => {
    const byProject = new Map<string, Thread[]>()
    for (const t of threads()) {
      if (t.pinned_at || t.settled_at) continue
      const name = projectName(t)
      const list = byProject.get(name)
      if (list) list.push(t)
      else byProject.set(name, [t])
    }
    return [...byProject.entries()]
      .map(([name, open]) => {
        open.sort((a, b) => b.created_at - a.created_at || a.id.localeCompare(b.id))
        const keep = (t: Thread) => needsYou(shown(t)) || t.id === current()
        return {
          name,
          keep,
          flag: mostUrgent(open.map(shown)),
          open,
          hasCurrent: open.some((t) => t.id === current()),
        }
      })
      .sort((a, b) => a.name.localeCompare(b.name))
  })
  const settled = createMemo(() =>
    threads()
      .filter((t) => t.settled_at && !t.pinned_at)
      .sort((a, b) => (b.settled_at ?? b.updated_at) - (a.settled_at ?? a.updated_at) || b.created_at - a.created_at),
  )
  const hubProject = (name: string) => Object.values(state.projects).find((p) => p.name === name)
  const empty = () => state.loaded && pinned().length === 0 && groups().length === 0
  return (
    <aside class="flex h-full w-full flex-col bg-panel">
      <div class="flex h-14 shrink-0 items-center gap-1 px-2.5">
        <a href="#/" aria-label="Corra" class="flex h-9 items-center rounded-lg px-1.5">
          <img src="/favicon.svg" alt="" class="size-6" />
        </a>
        <UsageMeter />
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
            <For each={pinned()}>{(t) => <Row t={t} active={current() === t.id} project={projectName(t)} />}</For>
          </Block>
        </Show>
        <For each={groups()}>
          {(g) => {
            const open = () => !folded()[g.name]
            const listed = () => (more()[g.name] ? g.open : g.open.filter((t, i) => i < SHOWN || g.keep(t)))
            const hidden = () => g.open.length - listed().length
            const p = () => hubProject(g.name)
            const machine = () => (p() ? projectMachine(p()!) : undefined)
            return (
              <Block
                title={g.name}
                folded={!open()}
                activeCollapsed={!open() && g.hasCurrent}
                count={!open() ? g.open.length : undefined}
                flag={open() ? undefined : g.flag}
                onFold={() => setFolded((f) => ({ ...f, [g.name]: !f[g.name] }))}
                newHref={`#/new/${encodeURIComponent(g.name)}`}
                settingsHref={p() ? `#/project/${p()!.id}` : undefined}
                trusted={!!p()?.trusted}
                side={<Show when={machine()}>{(m) => <MachineTag m={m()} />}</Show>}
              >
                <Show when={open()}>
                  <For each={listed()}>{(t) => <Row t={t} active={current() === t.id} />}</For>
                  <Show when={hidden() > 0 || more()[g.name]}>
                    <button
                      class="flex h-8 w-full items-center border-t border-line/60 px-3 text-[12.5px] text-mute hover:text-ink max-md:h-10"
                      onClick={() => setMore((m) => ({ ...m, [g.name]: !m[g.name] }))}
                    >
                      {more()[g.name] ? 'Show fewer' : `Show ${hidden()} more`}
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
                <For each={settled()}>{(t) => <Row t={t} active={current() === t.id} project={projectName(t)} />}</For>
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
  const up = () => state.conn === 'open'
  return (
    <Show when={!up()}>
      <a href="#/settings" class="flex h-8 items-center gap-1.5 rounded-lg px-2 text-[12.5px] text-faint hover:text-mute">
        <span class="size-1.5 rounded-full bg-warn" />
        Reconnecting
      </a>
    </Show>
  )
}

const block = 'overflow-hidden rounded-xl border border-line bg-raised'

const hoverBtn =
  'flex size-[26px] shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/[0.06] hover:text-ink max-md:size-11'

function MachineTag(props: { m: Machine }) {
  const laptop = () => paired(props.m.provider)
  const label = () => (laptop() ? props.m.name : machineWord(props.m))
  const tip = () =>
    laptop() ? `${props.m.name}: ${machineWord(props.m)}` : `${providerLabel(props.m.provider)} machine: ${machineWord(props.m)}`
  return (
    <span
      class="flex min-w-[13px] items-center gap-1 overflow-hidden text-[11.5px] font-medium"
      classList={{ 'text-ok': props.m.status === 'connected', 'text-mute': props.m.status !== 'connected' }}
      title={tip()}
    >
      {laptop() ? <Laptop size={13} class="shrink-0" /> : <Cloud size={13} class="shrink-0" />}
      <span class="truncate">{label()}</span>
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
        </button>
        <div class="grid min-w-14 shrink-[4] items-center justify-items-end *:col-start-1 *:row-start-1 max-md:min-w-[13px]">
          <Show when={props.side}>
            <div
              class="flex min-w-[13px] max-w-full md:pr-2"
              classList={{ 'md:group-hover:opacity-0 md:group-has-[:focus-visible]:opacity-0': actions() }}
            >
              {props.side}
            </div>
          </Show>
          <Show when={actions()}>
            <div class="flex shrink-0 gap-1 opacity-0 group-hover:opacity-100 group-has-[:focus-visible]:opacity-100 max-md:hidden">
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

const TONE: Record<Shown, string> = {
  waiting: 'text-warn',
  error: 'text-bad',
  running: 'text-accent',
  starting: 'text-accent',
  done: 'text-done',
  idle: '',
}

const FLAG: Partial<Record<Shown, string>> = {
  waiting: 'A thread here needs you',
  error: 'A thread here failed',
  done: 'A thread here is done',
}

function Row(props: { t: Thread; active: boolean; project?: string }) {
  const shown = () => shownStatus(props.t.status, unread(props.t), props.active)
  const word = () => (shown() === 'error' && limitedNow(state.usage[props.t.agent]) ? 'Limited' : statusWord[shown()])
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
      class="group/card flex min-w-0 flex-col gap-0.5 border-t border-line/60 px-3 py-2 transition-colors duration-100 first:border-t-0 max-md:py-3"
      classList={{ 'bg-ink/[0.045]': props.active, 'hover:bg-ink/[0.03]': !props.active }}
      title={props.project ? `${props.t.title} · ${props.project}` : undefined}
    >
      <span
        class="truncate text-[14px] leading-5 transition-colors duration-100"
        classList={{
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
            <span class={`font-medium ${TONE[shown()]}`}>{word()}</span>
          </span>
        </Show>
        <Show when={props.project}>
          <span class="min-w-0 truncate text-faint">{props.project}</span>
        </Show>
        <span class="num ml-auto shrink-0 text-[12px] text-mute">{ago(props.t.updated_at)}</span>
      </span>
    </a>
  )
}
