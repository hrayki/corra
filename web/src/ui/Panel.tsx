import { ErrorBoundary, Show, createMemo, createSignal, lazy, type JSX } from 'solid-js'
import X from 'lucide-solid/icons/x'
import RotateCw from 'lucide-solid/icons/rotate-cw'
import FileDiff from 'lucide-solid/icons/file-diff'
import FolderTree from 'lucide-solid/icons/folder-tree'
import SquareTerminal from 'lucide-solid/icons/square-terminal'
import Bot from 'lucide-solid/icons/bot'
import Network from 'lucide-solid/icons/network'
import { call, state } from '../lib/store'
import { lazyPart } from '../lib/version'
import { panel, panelOverlays, panelWidth, setPanel, setPanelWidth, windowWidth } from '../lib/panel'
import { refreshChanges, totals } from '../lib/changes'
import { providerOf } from '../lib/catalog'
import { AgentPanel } from './Agents'
import { DiffPanel } from './panel/DiffPanel'
import { FilesPanel } from './panel/FilesPanel'
import { SwarmPanel } from './panel/SwarmPanel'
import { workersOf } from '../lib/swarm'
import { Btn } from './bits'
import type { MachineStatus } from '../proto/MachineStatus'

const TerminalPanel = lazy(lazyPart(() => import('./Terminal').then((m) => ({ default: m.TerminalPanel }))))

function Part(props: { what: string; children: JSX.Element }) {
  return (
    <ErrorBoundary
      fallback={
        <div class="p-6 text-[13px] text-mute">
          Couldn't load {props.what}. Corra may have been updated since this page opened.{' '}
          <button class="underline decoration-line underline-offset-4 hover:text-ink" onClick={() => location.reload()}>
            Reload
          </button>
        </div>
      }
    >
      {props.children}
    </ErrorBoundary>
  )
}

export function projectOf(thread: string) {
  const t = state.threads[thread]
  return t ? state.projects[t.project] : undefined
}

export function machineOf(thread: string) {
  const t = state.threads[thread]
  if (!t) return undefined
  if (t.machine && state.machines[t.machine]) return state.machines[t.machine]
  return Object.values(state.machines)
    .filter((m) => m.project === t.project && m.status !== 'destroyed')
    .sort((a, b) => b.created_at - a.created_at)[0]
}

const AWAY: Partial<Record<MachineStatus, string>> = {
  offline: 'This project’s machine isn’t answering.',
  creating: 'This project’s machine is starting.',
  failed: 'This project’s machine failed to start.',
  destroying: 'This project’s machine is being removed.',
}

export function machineAway(thread: string) {
  return machineOf(thread)?.status !== 'connected'
}

export function WakeNotice(props: { thread: string; compact?: boolean }) {
  const [waking, setWaking] = createSignal(false)
  const [err, setErr] = createSignal('')
  const p = () => projectOf(props.thread)
  const m = () => machineOf(props.thread)
  const makes = () => !!providerOf(p()?.provider)?.creates_machines
  const stage = () => (p() ? state.projectStatus[p()!.id]?.stage : undefined)
  const needsWake = () => !!p() && makes() && m()?.status !== 'connected'
  const offline = () => !!p() && !makes() && m()?.status !== 'connected'
  const box = () =>
    props.compact
      ? 'flex items-center gap-2 border-b border-line bg-panel px-3 py-2 text-[12px]'
      : 'm-4 rounded-xl border border-line bg-panel p-4 text-[13px]'
  const wake = async () => {
    const proj = p()
    if (!proj) return
    setErr('')
    setWaking(true)
    try {
      await call({ op: 'wake_project', project: proj.id })
    } catch (e) {
      setErr((e as Error).message)
    } finally {
      setWaking(false)
    }
  }
  return (
    <>
      <Show when={offline()}>
        <div class={box()}>
          <span class="min-w-0 flex-1 text-mute">{m()?.name ?? 'This thread’s computer'} is offline.</span>
        </div>
      </Show>
      <Show when={needsWake()}>
        <div class={box()}>
          <div class="min-w-0 flex-1">
            <Show
              when={stage() || waking()}
              fallback={
                <span class="text-mute">
                  {m() ? (AWAY[m()!.status] ?? 'This project’s machine is asleep.') : 'This project doesn’t have a running machine yet.'}
                </span>
              }
            >
              <span class="inline-flex items-center gap-2 text-ink">
                <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                {stage() ?? 'Waking machine…'}
              </span>
            </Show>
            <Show when={err()}>
              <div class="mt-1 text-[12px] text-bad">{err()}</div>
            </Show>
          </div>
          <Show when={!stage() && !waking()}>
            <Btn kind="primary" onClick={() => void wake()}>
              Wake machine
            </Btn>
          </Show>
        </div>
      </Show>
    </>
  )
}

export function SidePanel(props: { thread: string }) {
  const workers = createMemo(() => workersOf(Object.values(state.threads), props.thread))
  const tab = () => (panel()?.kind === 'swarm' && !workers().length ? 'diff' : panel()?.kind)
  const changed = () => totals(props.thread).files
  const startDrag = (e: PointerEvent) => {
    e.preventDefault()
    const move = (ev: PointerEvent) => setPanelWidth(window.innerWidth - ev.clientX)
    const up = () => {
      window.removeEventListener('pointermove', move)
      window.removeEventListener('pointerup', up)
    }
    window.addEventListener('pointermove', move)
    window.addEventListener('pointerup', up)
  }
  return (
    <aside
      class="relative flex min-w-0 flex-col border-line bg-bg max-md:flex-1 md:shrink-0 md:border-l"
      classList={{ 'md:absolute md:inset-y-0 md:right-0 md:z-20 md:shadow-[var(--shadow)]': panelOverlays() }}
      style={{ width: windowWidth() >= 768 ? (panelOverlays() ? 'min(100%, 640px)' : `${panelWidth()}px`) : undefined }}
    >
      <div class="absolute top-0 bottom-0 -left-1 z-10 w-2 cursor-col-resize max-md:hidden" onPointerDown={startDrag} />
      <div class="flex h-[52px] shrink-0 items-center gap-1 border-b border-line px-3">
        <div class="flex min-w-0 flex-1 items-center gap-1 no-scrollbar overflow-x-auto">
          <Show when={workers().length}>
            <Tab
              active={tab() === 'swarm'}
              onClick={() => setPanel({ kind: 'swarm' })}
              icon={<Network size={14} />}
              label="Swarm"
              count={workers().length}
            />
          </Show>
          <Tab
            active={tab() === 'diff'}
            onClick={() => setPanel({ kind: 'diff' })}
            icon={<FileDiff size={14} />}
            label="Changes"
            count={changed()}
          />
          <Tab active={tab() === 'files'} onClick={() => setPanel({ kind: 'files' })} icon={<FolderTree size={14} />} label="Files" />
          <Tab
            active={tab() === 'terminal'}
            onClick={() => setPanel({ kind: 'terminal' })}
            icon={<SquareTerminal size={14} />}
            label="Terminal"
          />
          <Show when={tab() === 'agent'}>
            <Tab active onClick={() => {}} icon={<Bot size={14} />} label="Agent" />
          </Show>
        </div>
        <Show when={tab() === 'diff' && !(panel() as { turn?: string }).turn}>
          <button
            aria-label="Check for changes again"
            title="Check again"
            class="flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
            onClick={() => void refreshChanges(props.thread)}
          >
            <RotateCw size={15} />
          </button>
        </Show>
        <button
          aria-label="Close panel"
          title="Close"
          class="flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
          onClick={() => setPanel(null)}
        >
          <X size={16} />
        </button>
      </div>
      <div class="min-h-0 flex-1 overflow-auto">
        <Show when={tab() === 'swarm'}>
          <SwarmPanel workers={workers()} />
        </Show>
        <Show when={tab() === 'diff'}>
          <DiffPanel thread={props.thread} turn={(panel() as { turn?: string }).turn} file={(panel() as { file?: string }).file} />
        </Show>
        <Show when={tab() === 'files'}>
          <FilesPanel thread={props.thread} />
        </Show>
        <Show when={tab() === 'terminal'}>
          <Part what="the terminal">
            <TerminalPanel thread={props.thread} />
          </Part>
        </Show>
        <Show when={panel()?.kind === 'agent' && (panel() as { tool: string }).tool} keyed>
          {(tool) => <AgentPanel thread={props.thread} tool={tool} />}
        </Show>
      </div>
    </aside>
  )
}

function Tab(props: { active: boolean; onClick: () => void; icon: JSX.Element; label: string; count?: number }) {
  return (
    <button
      ref={(el) => props.active && queueMicrotask(() => el.scrollIntoView({ block: 'nearest', inline: 'nearest' }))}
      aria-label={props.label}
      class="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-[13px] whitespace-nowrap"
      classList={{ 'bg-ink/[0.06] font-medium text-ink': props.active, 'text-mute hover:text-ink': !props.active }}
      onClick={props.onClick}
    >
      {props.icon}
      <span classList={{ 'max-md:hidden': !props.active }}>{props.label}</span>
      <Show when={props.count}>
        <span class="num text-[11.5px] text-faint">{props.count}</span>
      </Show>
    </button>
  )
}
