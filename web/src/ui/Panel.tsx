import { Show, createMemo, lazy, type JSX } from 'solid-js'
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
import { poppedOut } from '../lib/layout'
import { Changed, PanelToggle } from './PanelToggle'
import { IconBtn, LazyPane } from './controls'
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
      class="relative flex min-w-0 flex-col border-line max-md:flex-1 md:shrink-0 md:border-l"
      classList={{
        'bg-pane': !panelOverlays(),
        'bg-bg md:absolute md:inset-y-0 md:right-0 md:z-20 md:shadow-[var(--shadow)]': panelOverlays(),
      }}
      style={{ width: windowWidth() >= 768 ? (panelOverlays() ? 'min(100%, 640px)' : `${panelWidth()}px`) : undefined }}
    >
      <div class="absolute top-0 bottom-0 -left-1 z-10 w-2 cursor-col-resize max-md:hidden" onPointerDown={startDrag} />
      <div class="panel-bar flex h-8 max-md:h-11 shrink-0 items-center gap-1 border-b border-line pr-2 pl-2 max-md:pr-0">
        <div
          role="tablist"
          aria-label="Side panel views"
          class="@container flex min-w-0 flex-1 items-center gap-1 no-scrollbar overflow-x-auto"
          onKeyDown={(e) => {
            const step = e.key === 'ArrowLeft' ? -1 : e.key === 'ArrowRight' ? 1 : 0
            if (!step && e.key !== 'Home' && e.key !== 'End') return
            const all = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]')]
            const i = all.indexOf(document.activeElement as HTMLElement)
            if (i < 0) return
            const next = e.key === 'Home' ? 0 : e.key === 'End' ? all.length - 1 : (i + step + all.length) % all.length
            all[next].focus()
            all[next].click()
            e.preventDefault()
          }}
        >
          <Show when={started().length}>
            <Tab
              tab="threads"
              active={tab() === 'threads'}
              onClick={() => setPanel({ kind: 'threads' })}
              icon={<Network size={14} />}
              label="Threads"
              count={started().length}
            />
          </Show>
          <Tab
            tab="diff"
            active={tab() === 'diff'}
            onClick={() => setPanel({ kind: 'diff' })}
            icon={<FileDiff size={14} />}
            label="Changes"
            count={changed()}
          />
          <Tab
            tab="files"
            active={tab() === 'files'}
            onClick={() => setPanel({ kind: 'files' })}
            icon={<FolderTree size={14} />}
            label="Files"
          />
          <Tab
            tab="terminal"
            active={tab() === 'terminal'}
            onClick={() => setPanel({ kind: 'terminal' })}
            icon={<SquareTerminal size={14} />}
            label="Terminal"
          />
          <Tab
            tab="phone"
            active={tab() === 'phone'}
            onClick={() => setPanel({ kind: 'phone' })}
            icon={<Smartphone size={14} />}
            label="Phone"
          />
          <Show when={tab() === 'agent'}>
            <Tab tab="agent" active onClick={() => {}} icon={<Bot size={14} />} label="Agent" />
          </Show>
        </div>
        <Show when={tab() === 'diff' && !(panel() as { turn?: string }).turn}>
          <IconBtn label="Check for changes again" class="size-[26px]! max-md:size-10!" onClick={() => void refreshChanges(props.thread)}>
            <RotateCw size={15} />
          </IconBtn>
        </Show>
        <PanelToggle>
          <span class="flex" classList={{ 'md:hidden': !poppedOut(), hidden: poppedOut() }}>
            <Changed thread={props.thread} />
          </span>
        </PanelToggle>
      </div>
      <div
        role="tabpanel"
        id="side-panel-content"
        aria-labelledby={tab() ? `side-panel-tab-${tab()}` : undefined}
        class="min-h-0 flex-1 overflow-auto"
        classList={{ 'overflow-hidden': tab() === 'threads' }}
      >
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

function Tab(props: { tab: string; active: boolean; onClick: () => void; icon: JSX.Element; label: string; count?: number }) {
  return (
    <button
      data-ui="button"
      id={`side-panel-tab-${props.tab}`}
      role="tab"
      type="button"
      aria-selected={props.active}
      aria-controls="side-panel-content"
      tabIndex={props.active ? 0 : -1}
      ref={(el) => props.active && queueMicrotask(() => el.scrollIntoView({ block: 'nearest', inline: 'nearest' }))}
      aria-label={props.label}
      class="inline-flex h-[26px] shrink-0 items-center gap-1.5 rounded-md px-2 text-[12.5px] whitespace-nowrap max-md:h-10 max-md:px-2.5 max-md:text-[13px]"
      classList={{ 'bg-ink/[0.06] font-medium text-ink': props.active, 'text-mute hover:text-ink': !props.active }}
      onClick={props.onClick}
    >
      {props.icon}
      <span classList={{ '@max-[460px]:hidden': !props.active }}>{props.label}</span>
      <Show when={props.count}>
        <span class="num text-[11.5px] text-faint">{props.count}</span>
      </Show>
    </button>
  )
}
