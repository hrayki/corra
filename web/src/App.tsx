import { Match, Show, Switch, createSignal, lazy, onMount } from 'solid-js'
import { Sidebar } from './ui/Sidebar'
import { ThreadPane } from './ui/ThreadPane'
import { NewThread } from './ui/NewThread'
import { LazyPane } from './ui/controls'
import { ContextMenuHost } from './ui/menus'
import { PictureViewer } from './ui/pictures'
import { RenameDialog, ToastHost } from './ui/Overlays'
import { hubOrigin } from './lib/auth'
import { boot, closeHubSetup, enterOfflineMode, openHubSetup } from './lib/connect'
import { paletteOpen, setPaletteOpen } from './lib/dialogs'
import { canLeaveHubSetup, hubConfigured, hubDown, localActive, localUnsynced, screen } from './lib/state'
import { desktop } from './lib/bridge'
import { initDesktopBridge } from './lib/desktop'
import { route } from './lib/nav'
import { lazyPart } from './lib/version'
import './lib/theme'
import PanelLeftOpen from 'lucide-solid/icons/panel-left-open'
import SquarePen from 'lucide-solid/icons/square-pen'
import SettingsIcon from 'lucide-solid/icons/settings'
import { poppedOut, setSidebarWidth, sidebarCollapsed, sidebarWidth, toggleSidebar } from './lib/layout'

const rail = 'flex size-8 items-center justify-center rounded-lg text-sidebar-mute hover:bg-ink/[0.06] hover:text-sidebar-text'
import './lib/typeto'
import './lib/tooltip'
import './lib/notify'
import { href } from './lib/route'
import { keyLabel, pressed, useKeys } from './lib/keymap'

const Settings = lazy(lazyPart(() => import('./ui/Settings').then((m) => ({ default: m.Settings }))))
const Gate = lazy(lazyPart(() => import('./ui/Gate').then((m) => ({ default: m.Gate }))))
const UsagePage = lazy(lazyPart(() => import('./ui/usage/UsagePage').then((m) => ({ default: m.UsagePage }))))
const DesktopSetup = lazy(lazyPart(() => import('./ui/DesktopSetup').then((m) => ({ default: m.DesktopSetup }))))
const CommandPalette = lazy(lazyPart(() => import('./ui/CommandPalette').then((m) => ({ default: m.CommandPalette }))))
const NewProject = lazy(lazyPart(() => import('./ui/NewProject').then((m) => ({ default: m.NewProject }))))
const ImportSession = lazy(lazyPart(() => import('./ui/ImportSession').then((m) => ({ default: m.ImportSession }))))
const ProjectPage = lazy(lazyPart(() => import('./ui/ProjectPage').then((m) => ({ default: m.ProjectPage }))))

export default function App() {
  onMount(() => {
    initDesktopBridge()
    void boot()
  })
  return (
    <Switch>
      <Match when={screen() === 'loading'}>
        <div class="h-full" />
      </Match>
      <Match when={screen() === 'setup'}>
        <LazyPane what="hub setup" class="h-full">
          <DesktopSetup canBack={canLeaveHubSetup()} onBack={() => closeHubSetup()} />
        </LazyPane>
      </Match>
      <Match when={screen() === 'unreachable'}>
        <div class="flex h-full items-center justify-center bg-bg p-6 text-center text-ink">
          <div class="w-full max-w-sm">
            <img src="/favicon.svg" alt="" class="mx-auto mb-4 size-8" />
            <p class="text-[15px] font-medium">Can&apos;t reach Corra.</p>
            <Show when={desktop() && hubOrigin()}>
              <p class="mt-1 truncate font-mono text-[12px] text-mute">{hubOrigin()}</p>
            </Show>
            <div class="mt-4 flex flex-wrap items-center justify-center gap-4">
              <button class="text-[13px] underline decoration-line underline-offset-4 hover:text-ink" onClick={() => location.reload()}>
                Try again
              </button>
              <Show when={desktop()}>
                <button
                  class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
                  onClick={() => openHubSetup()}
                >
                  Change hub
                </button>
              </Show>
            </div>
          </div>
        </div>
      </Match>
      <Match when={screen() === 'signin'}>
        <LazyPane what="sign-in" class="h-full">
          <Gate onDone={() => location.reload()} onOffline={() => enterOfflineMode()} onChangeHub={() => openHubSetup()} />
        </LazyPane>
      </Match>
      <Match when={screen() === 'ready'}>
        <Main />
      </Match>
    </Switch>
  )
}

function Main() {
  const r = route
  const [dragging, setDragging] = createSignal(false)
  const offline = () => hubConfigured() && hubDown()
  useKeys('global', (e) => {
    if (!pressed(e, 'mod+k')) return false
    setPaletteOpen((v) => !v)
    return true
  })
  return (
    <div class="flex h-full">
      <PictureViewer />
      <ContextMenuHost />
      <ToastHost />
      <RenameDialog />
      <Show when={paletteOpen()}>
        <LazyPane what="the command palette" onClose={() => setPaletteOpen(false)} class="fixed inset-0 z-50 bg-bg/80 backdrop-blur-xs">
          <CommandPalette />
        </LazyPane>
      </Show>
      <Show when={!poppedOut() && sidebarCollapsed()}>
        <div data-ui="sidebar" class="hidden h-full w-12 shrink-0 flex-col items-center border-r border-sidebar-border md:flex">
          <div data-ui="sidebar-wallpaper" aria-hidden="true" />
          <div class="flex flex-col items-center gap-1 py-2.5">
            <a href={href({ kind: 'home' })} aria-label="Corra" class="flex size-8 items-center justify-center rounded-lg">
              <img src="/favicon.svg" alt="" class="size-[22px]" />
            </a>
            <a href={href({ kind: 'new' })} class={rail} aria-label="New thread" title="New thread">
              <SquarePen size={16} />
            </a>
          </div>
          <div class="flex-1" />
          <a href={href({ kind: 'settings' })} class={rail} aria-label="Settings" title="Settings">
            <SettingsIcon size={16} />
          </a>
          <div class="mt-1 flex h-[52px] w-full items-center justify-center border-t border-line">
            <button
              class={rail}
              aria-label="Show the sidebar"
              title={`Show the sidebar (${keyLabel('mod+b')})`}
              onClick={() => toggleSidebar(false)}
            >
              <PanelLeftOpen size={16} />
            </button>
          </div>
        </div>
      </Show>
      <div
        class="relative h-full shrink-0 md:border-r md:border-sidebar-border"
        style={{ '--sidebar': `${sidebarWidth()}px` }}
        classList={{
          'max-md:hidden': r().kind !== 'home',
          'max-md:w-full': r().kind === 'home',
          'md:w-[var(--sidebar)]': true,
          'md:hidden': sidebarCollapsed(),
          hidden: poppedOut(),
        }}
      >
        <Sidebar />
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize the sidebar"
          title="Drag to resize"
          class="group absolute top-0 -right-[4px] z-10 flex h-full w-[8px] cursor-col-resize justify-center max-md:hidden"
          onPointerDown={(e) => {
            e.preventDefault()
            const start = e.clientX
            const from = sidebarWidth()
            const move = (ev: PointerEvent) => setSidebarWidth(from + ev.clientX - start)
            const up = () => {
              window.removeEventListener('pointermove', move)
              window.removeEventListener('pointerup', up)
              document.body.style.cursor = ''
              setDragging(false)
            }
            setDragging(true)
            document.body.style.cursor = 'col-resize'
            window.addEventListener('pointermove', move)
            window.addEventListener('pointerup', up)
          }}
          onDblClick={() => setSidebarWidth(268)}
        >
          <div
            class="h-full w-[2px] transition-colors duration-150 group-hover:bg-ink/20 group-hover:delay-300"
            classList={{ 'bg-ink/20': dragging() }}
          />
        </div>
      </div>
      <main class="flex min-w-0 flex-1 flex-col" classList={{ 'max-md:hidden': r().kind === 'home' && !poppedOut() }}>
        <Show when={offline()}>
          <div class="border-b border-line bg-warn/10 px-5 py-1.5 text-[12.5px]">
            <Show when={localActive()} fallback="Reconnecting to the hub…">
              Hub offline · local computer active
              <Show when={localUnsynced() > 0}> · {localUnsynced()} queued to sync</Show>
            </Show>
          </div>
        </Show>
        <Switch>
          <Match when={r().kind === 'thread' && (r() as { id: string }).id} keyed>
            {(id) => <ThreadPane id={id} />}
          </Match>
          <Match when={r().kind === 'settings'}>
            <LazyPane what="Settings" backHref={href({ kind: 'home' })}>
              <Settings />
            </LazyPane>
          </Match>
          <Match when={r().kind === 'usage'}>
            <LazyPane what="Usage" backHref={href({ kind: 'home' })}>
              <UsagePage />
            </LazyPane>
          </Match>
          <Match when={r().kind === 'new-project'}>
            <LazyPane what="New project" backHref={href({ kind: 'home' })}>
              <NewProject />
            </LazyPane>
          </Match>
          <Match when={r().kind === 'import'}>
            <LazyPane what="Import session" backHref={href({ kind: 'home' })}>
              <ImportSession machine={(r() as { machine?: string }).machine} />
            </LazyPane>
          </Match>
          <Match when={r().kind === 'project' && (r() as { id: string }).id} keyed>
            {(id) => (
              <LazyPane what="this project" backHref={href({ kind: 'home' })}>
                <ProjectPage id={id} />
              </LazyPane>
            )}
          </Match>
          <Match when={true}>
            <NewThread project={(r() as { project?: string }).project} />
          </Match>
        </Switch>
      </main>
    </div>
  )
}
