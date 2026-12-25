import { Match, Show, Switch, createSignal, lazy, onMount } from 'solid-js'
import { Sidebar } from './ui/Sidebar'
import { ThreadPane } from './ui/ThreadPane'
import { NewThread } from './ui/NewThread'
import { LazyPane } from './ui/controls'
import { ContextMenuHost } from './ui/menus'
import { PictureViewer } from './ui/pictures'
import { RenameDialog, ToastHost } from './ui/Overlays'
import { hubOrigin } from './lib/auth'
import { Strip } from './ui/Strip'
import { HubNote } from './ui/HubNotice'
import { boot, closeHubSetup, enterOfflineMode, openHubSetup } from './lib/connect'
import { paletteOpen, setPaletteOpen } from './lib/dialogs'
import { canLeaveHubSetup, screen } from './lib/state'
import { desktop } from './lib/bridge'
import { initDesktopBridge } from './lib/desktop'
import { go, goBack, route } from './lib/nav'
import { settling } from './lib/dialogs'
import { lazyPart } from './lib/version'
import { takeOffTheme, theme } from './lib/theme'
import { poppedOut, setSidebarWidth, sidebarCollapsed, sidebarWidth } from './lib/layout'

import './lib/typeto'
import './lib/tooltip'
import './lib/notify'
import { href } from './lib/route'
import { pressed, useKeys } from './lib/keymap'

const SettleDialog = lazy(lazyPart(() => import('./ui/SettleDialog').then((m) => ({ default: m.SettleDialog }))))
const Scene = lazy(lazyPart(() => import('./ui/Scene')))
const Settings = lazy(lazyPart(() => import('./ui/Settings').then((m) => ({ default: m.Settings }))))
const Gate = lazy(lazyPart(() => import('./ui/Gate').then((m) => ({ default: m.Gate }))))
const UsagePage = lazy(lazyPart(() => import('./ui/usage/UsagePage').then((m) => ({ default: m.UsagePage }))))
const AllAgents = lazy(lazyPart(() => import('./ui/AllAgents').then((m) => ({ default: m.AllAgents }))))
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
  onMount(() => void AllAgents.preload().catch((e) => console.warn('could not load all agents early', e)))
  const r = route
  const [dragging, setDragging] = createSignal(false)
  useKeys('global', (e) => {
    if (!pressed(e, 'mod+k')) return false
    setPaletteOpen((v) => !v)
    return true
  })
  useKeys('global', (e) => {
    if (!pressed(e, 'mod+j')) return false
    if (route().kind === 'agents') goBack()
    else go({ kind: 'agents' })
    return true
  })
  useKeys('global', (e) => {
    if (e.code !== 'KeyC' || !e.altKey || !(e.ctrlKey || e.metaKey) || e.getModifierState('AltGraph')) return false
    takeOffTheme()
    return true
  })
  return (
    <div class="isolate flex h-full">
      <div data-ui="art" aria-hidden="true" />
      <Show when={theme().scene}>
        <LazyPane what="the theme's scene" class="hidden">
          <Scene />
        </LazyPane>
      </Show>
      <PictureViewer />
      <ContextMenuHost />
      <ToastHost />
      <RenameDialog />
      <Show when={settling()}>
        <SettleDialog />
      </Show>
      <Show when={paletteOpen()}>
        <LazyPane what="the command palette" onClose={() => setPaletteOpen(false)} class="fixed inset-0 z-50 bg-bg/80 backdrop-blur-xs">
          <CommandPalette />
        </LazyPane>
      </Show>
      <Show when={!poppedOut() && sidebarCollapsed()}>
        <Strip />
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
      <main
        data-page={r().kind}
        class="flex min-w-0 flex-1 flex-col"
        classList={{
          page: r().kind !== 'thread',
          'max-md:hidden': r().kind === 'home' && !poppedOut(),
        }}
      >
        <div classList={{ 'md:hidden': !sidebarCollapsed() && !poppedOut() }}>
          <HubNote />
        </div>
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
          <Match when={r().kind === 'agents'}>
            <LazyPane what="your agents" backHref={href({ kind: 'home' })}>
              <AllAgents />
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
