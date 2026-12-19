import { Show, createMemo, lazy, type JSX } from 'solid-js'
import X from 'lucide-solid/icons/x'
import RotateCw from 'lucide-solid/icons/rotate-cw'
import FileDiff from 'lucide-solid/icons/file-diff'
import FolderTree from 'lucide-solid/icons/folder-tree'
import SquareTerminal from 'lucide-solid/icons/square-terminal'
import Smartphone from 'lucide-solid/icons/smartphone'
import Bot from 'lucide-solid/icons/bot'
import Network from 'lucide-solid/icons/network'
import { state } from '../lib/state'
import { lazyPart } from '../lib/version'
import { panel, panelOverlays, panelWidth, setPanel, setPanelWidth, windowWidth } from '../lib/panel'
import { refreshChanges, totals } from '../lib/changes'
import { StartedPanel } from './panel/StartedPanel'
import { LazyPane } from './controls'
import { startedBy } from '../lib/nested'

const TerminalPanel = lazy(lazyPart(() => import('./Terminal').then((m) => ({ default: m.TerminalPanel }))))
const PhonePanel = lazy(lazyPart(() => import('./Phone').then((m) => ({ default: m.PhonePanel }))))
const DiffPanel = lazy(lazyPart(() => import('./panel/DiffPanel').then((m) => ({ default: m.DiffPanel }))))
const FilesPanel = lazy(lazyPart(() => import('./panel/FilesPanel').then((m) => ({ default: m.FilesPanel }))))
const AgentPanel = lazy(lazyPart(() => import('./panel/AgentPanel').then((m) => ({ default: m.AgentPanel }))))

export function SidePanel(props: { thread: string }) {
  const started = createMemo(() => startedBy(Object.values(state.threads), props.thread))
  const tab = () => (panel()?.kind === 'threads' && !started().length ? 'diff' : panel()?.kind)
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
      data-ui="side-panel"
      class="relative flex min-w-0 flex-col border-line bg-bg max-md:flex-1 md:shrink-0 md:border-l"
      classList={{ 'md:absolute md:inset-y-0 md:right-0 md:z-20 md:shadow-[var(--shadow)]': panelOverlays() }}
      style={{ width: windowWidth() >= 768 ? (panelOverlays() ? 'min(100%, 640px)' : `${panelWidth()}px`) : undefined }}
    >
      <div class="absolute top-0 bottom-0 -left-1 z-10 w-2 cursor-col-resize max-md:hidden" onPointerDown={startDrag} />
      <div class="flex h-[52px] shrink-0 items-center gap-1 border-b border-line px-3">
        <div class="flex min-w-0 flex-1 items-center gap-1 no-scrollbar overflow-x-auto">
          <Show when={started().length}>
            <Tab
              active={tab() === 'threads'}
              onClick={() => setPanel({ kind: 'threads' })}
              icon={<Network size={14} />}
              label="Threads"
              count={started().length}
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
          <Tab active={tab() === 'phone'} onClick={() => setPanel({ kind: 'phone' })} icon={<Smartphone size={14} />} label="Phone" />
          <Show when={tab() === 'agent'}>
            <Tab active onClick={() => {}} icon={<Bot size={14} />} label="Agent" />
          </Show>
        </div>
        <Show when={tab() === 'diff' && !(panel() as { turn?: string }).turn}>
          <button
            data-ui="button"
            aria-label="Check for changes again"
            title="Check again"
            class="flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
            onClick={() => void refreshChanges(props.thread)}
          >
            <RotateCw size={15} />
          </button>
        </Show>
        <button
          data-ui="button"
          aria-label="Close panel"
          title="Close"
          class="flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
          onClick={() => setPanel(null)}
        >
          <X size={16} />
        </button>
      </div>
      <div class="min-h-0 flex-1 overflow-auto" classList={{ 'overflow-hidden': tab() === 'threads' }}>
        <Show when={tab() === 'threads'}>
          <StartedPanel parent={props.thread} threads={started()} />
        </Show>
        <Show when={tab() === 'diff'}>
          <LazyPane what="the changes">
            <DiffPanel thread={props.thread} turn={(panel() as { turn?: string }).turn} file={(panel() as { file?: string }).file} />
          </LazyPane>
        </Show>
        <Show when={tab() === 'files'}>
          <LazyPane what="the files">
            <FilesPanel thread={props.thread} />
          </LazyPane>
        </Show>
        <Show when={tab() === 'terminal'}>
          <LazyPane what="the terminal">
            <TerminalPanel thread={props.thread} />
          </LazyPane>
        </Show>
        <Show when={tab() === 'phone'}>
          <LazyPane what="the phone">
            <PhonePanel />
          </LazyPane>
        </Show>
        <Show when={panel()?.kind === 'agent' && (panel() as { tool: string }).tool} keyed>
          {(tool) => (
            <LazyPane what="the agent">
              <AgentPanel thread={props.thread} tool={tool} />
            </LazyPane>
          )}
        </Show>
      </div>
    </aside>
  )
}

function Tab(props: { active: boolean; onClick: () => void; icon: JSX.Element; label: string; count?: number }) {
  return (
    <button
      data-ui="button"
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
