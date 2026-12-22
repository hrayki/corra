import { For, Match, Show, Switch, createEffect, createMemo, on as changed, type JSX } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import SlidersHorizontal from 'lucide-solid/icons/sliders-horizontal'
import KeyRound from 'lucide-solid/icons/key-round'
import Bot from 'lucide-solid/icons/bot'
import Cpu from 'lucide-solid/icons/cpu'
import MessagesSquare from 'lucide-solid/icons/messages-square'
import Server from 'lucide-solid/icons/server'
import { hubConnected, state } from '../lib/state'
import { replaceRoute, route } from '../lib/nav'
import { GeneralPage } from './settings/GeneralPage'
import { AccountsPage } from './settings/AccountsPage'
import { AgentsPage } from './settings/AgentsPage'
import { ThreadsPage } from './settings/ThreadsPage'
import { MachinesPage } from './settings/MachinesPage'
import { HubPage } from './settings/HubPage'
import { href } from '../lib/route'
import { prefs } from '../lib/prefs'
import { desktop } from '../lib/bridge'

type PageKey = 'general' | 'accounts' | 'agents' | 'threads' | 'machines' | 'hub'

const PAGES: Record<string, PageKey> = {
  general: 'general',
  accounts: 'accounts',
  keys: 'accounts',
  agents: 'agents',
  threads: 'threads',
  machines: 'machines',
  hub: 'hub',
}

export function Settings() {
  const hubUp = () => hubConnected()
  const pages = createMemo(() => {
    const all: { key: PageKey; label: string; icon: (p: { size: number }) => JSX.Element; show: boolean; dot?: boolean }[] = [
      { key: 'general', label: 'General', icon: SlidersHorizontal, show: true },
      { key: 'accounts', label: 'Accounts', icon: KeyRound, show: hubUp() },
      { key: 'agents', label: 'Agents', icon: Bot, show: hubUp() },
      { key: 'threads', label: 'Threads', icon: MessagesSquare, show: hubUp() },
      { key: 'machines', label: 'Machines', icon: Cpu, show: true },
      { key: 'hub', label: 'Hub', icon: Server, show: hubUp() || !!desktop(), dot: !!state.hubUpdate?.version },
    ]
    return all.filter((p) => p.show)
  })
  const wanted = (): PageKey => {
    const r = route()
    const asked = r.kind === 'settings' ? r.page : undefined
    return PAGES[asked ?? ''] ?? PAGES[prefs.settingsPage.get() ?? ''] ?? 'general'
  }
  const on = () => (pages().some((p) => p.key === wanted()) ? wanted() : 'general')
  createEffect(() => {
    const r = route()
    if (r.kind === 'settings' && r.page && PAGES[r.page]) prefs.settingsPage.set(PAGES[r.page])
  })
  let pane: HTMLDivElement | undefined
  let tabs: HTMLDivElement | undefined
  createEffect(
    changed(on, () => {
      if (pane) pane.scrollTop = 0
      void document.fonts.ready.then(() => tabs?.querySelector('[aria-current]')?.scrollIntoView({ inline: 'center', block: 'nearest' }))
    }),
  )
  const go = (k: PageKey) => replaceRoute({ kind: 'settings', page: k })
  const link = (k: PageKey) => (e: MouseEvent) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return
    e.preventDefault()
    go(k)
  }
  return (
    <div ref={pane} class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto flex max-w-4xl gap-10 px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <nav class="sticky top-10 hidden w-44 shrink-0 self-start md:block" aria-label="Settings">
          <div class="mb-3 px-2.5 text-[13px] font-medium text-mute">Settings</div>
          <div class="space-y-0.5">
            <For each={pages()}>
              {(p) => (
                <a
                  href={href({ kind: 'settings', page: p.key })}
                  class="flex h-9 w-full items-center gap-2.5 rounded-lg px-2.5 text-[13.5px]"
                  classList={{
                    'bg-ink/[0.06] font-medium text-ink': on() === p.key,
                    'text-mute hover:bg-ink/[0.04] hover:text-ink': on() !== p.key,
                  }}
                  aria-current={on() === p.key ? 'page' : undefined}
                  onClick={link(p.key)}
                >
                  <span classList={{ 'text-accent': on() === p.key }}>
                    <p.icon size={16} />
                  </span>
                  <span class="flex-1">{p.label}</span>
                  <Show when={p.dot}>
                    <span class="size-1.5 rounded-full bg-accent" title="A new version is ready" />
                  </Show>
                </a>
              )}
            </For>
          </div>
        </nav>
        <div class="min-w-0 flex-1 md:max-w-2xl">
          <div class="mb-3 flex items-center gap-2 md:hidden">
            <a
              href={href({ kind: 'home' })}
              aria-label="Back"
              class="-ml-1 flex size-9 items-center justify-center rounded-lg text-mute hover:bg-ink/5"
            >
              <ArrowLeft size={18} />
            </a>
            <span class="text-[15px] font-semibold tracking-tight">Settings</span>
          </div>
          <div ref={tabs} class="relative -mx-4 mb-6 flex overflow-x-auto px-2.5 md:hidden">
            <For each={pages()}>
              {(p) => (
                <a
                  href={href({ kind: 'settings', page: p.key })}
                  class="flex h-9 shrink-0 items-center gap-1.5 rounded-lg px-1.5 text-[13px] whitespace-nowrap min-[400px]:px-2.5"
                  classList={{ 'bg-ink/[0.07] font-medium text-ink': on() === p.key, 'text-mute': on() !== p.key }}
                  aria-current={on() === p.key ? 'page' : undefined}
                  onClick={link(p.key)}
                >
                  {p.label}
                  <Show when={p.dot}>
                    <span class="size-1.5 rounded-full bg-accent" />
                  </Show>
                </a>
              )}
            </For>
          </div>
          <Switch>
            <Match when={on() === 'general'}>
              <GeneralPage />
            </Match>
            <Match when={on() === 'agents'}>
              <AgentsPage />
            </Match>
            <Match when={on() === 'accounts'}>
              <AccountsPage />
            </Match>
            <Match when={on() === 'threads'}>
              <ThreadsPage />
            </Match>
            <Match when={on() === 'machines'}>
              <MachinesPage />
            </Match>
            <Match when={on() === 'hub'}>
              <HubPage />
            </Match>
          </Switch>
        </div>
      </div>
    </div>
  )
}
