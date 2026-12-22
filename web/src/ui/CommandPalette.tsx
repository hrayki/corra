import { For, Show, createEffect, createMemo, createSignal } from 'solid-js'
import { Portal } from 'solid-js/web'
import Search from 'lucide-solid/icons/search'
import SquarePen from 'lucide-solid/icons/square-pen'
import FolderPlus from 'lucide-solid/icons/folder-plus'
import SettingsIcon from 'lucide-solid/icons/settings'
import Folder from 'lucide-solid/icons/folder'
import SunMoon from 'lucide-solid/icons/sun-moon'
import PanelLeft from 'lucide-solid/icons/panel-left'
import { liveStatus, state } from '../lib/state'
import { paletteOpen, setPaletteOpen } from '../lib/dialogs'
import { go, route } from '../lib/nav'
import { unread } from '../lib/seen'
import { shownStatus, statusWord, type Shown } from '../lib/status'
import { ago } from '../lib/format'
import { toggleSidebar } from '../lib/layout'
import { choice, putOn, setChoice, takeOffTheme, theme, themes, type ThemeChoice } from '../lib/theme'
import { StatusMark } from './status'
import { threadActions } from './actions'
import { pushToast } from '../lib/toast'
import { ProjectIcon } from './icons'
import type { Project } from '../proto/Project'
import { escapeCloses, keyLabel } from '../lib/keymap'

type PaletteEntry = {
  id: string
  section: string
  label: string
  hint?: string
  status?: Shown
  icon?: 'new' | 'project-new' | 'project' | 'settings' | 'sidebar' | 'theme'
  project?: Project
  disabled?: boolean
  run: () => void
}

export function CommandPalette() {
  const [query, setQuery] = createSignal('')
  const [selected, setSelected] = createSignal(0)
  let inputRef: HTMLInputElement | undefined

  escapeCloses(paletteOpen, () => setPaletteOpen(false), 'dialog')

  createEffect(() => {
    if (!paletteOpen()) return
    setQuery('')
    setSelected(0)
    queueMicrotask(() => inputRef?.focus())
  })

  const entries = createMemo<PaletteEntry[]>(() => {
    const q = query().trim().toLowerCase()
    const matches = (...parts: (string | undefined)[]) => {
      const hay = parts.filter(Boolean).join(' ').toLowerCase()
      return !q || q.split(/\s+/).every((t) => hay.includes(t))
    }
    const out: PaletteEntry[] = []

    const actions: PaletteEntry[] = [
      {
        id: 'act:new',
        section: 'Actions',
        label: 'New thread',
        hint: 'Start a conversation',
        icon: 'new',
        run: () => go({ kind: 'new' }),
      },
      {
        id: 'act:new-project',
        section: 'Actions',
        label: 'New project',
        icon: 'project-new',
        run: () => go({ kind: 'new-project' }),
      },
      {
        id: 'act:settings',
        section: 'Actions',
        label: 'Settings',
        icon: 'settings',
        run: () => go({ kind: 'settings' }),
      },
      {
        id: 'act:sidebar',
        section: 'Actions',
        label: 'Toggle sidebar',
        hint: keyLabel('mod+b'),
        icon: 'sidebar',
        run: () => toggleSidebar(),
      },
      {
        id: 'act:theme',
        section: 'Actions',
        label: 'Next theme',
        hint: theme().name,
        icon: 'theme',
        run: () => {
          const all = themes()
          putOn(all[(all.findIndex((t) => t.id === theme().id) + 1) % all.length])
        },
      },
    ]
    if (theme().id !== 'corra') {
      actions.push({
        id: 'act:plain',
        section: 'Actions',
        label: 'Back to the Corra theme',
        hint: keyLabel('mod+alt+c'),
        icon: 'theme',
        run: takeOffTheme,
      })
    }
    if (theme().modes.length > 1) {
      actions.push({
        id: 'act:mode',
        section: 'Actions',
        label: 'Cycle light and dark',
        hint: choice(),
        icon: 'theme',
        run: () => {
          const order: ThemeChoice[] = ['auto', 'light', 'dark']
          setChoice(order[(order.indexOf(choice()) + 1) % order.length])
        },
      })
    }
    for (const a of actions) if (matches(a.label, a.hint)) out.push(a)

    const settings = (id: string, label: string, page: string) => ({
      id: `settings:${id}`,
      label,
      run: () => go({ kind: 'settings', page }),
    })
    const settingsPages: { id: string; label: string; run: () => void }[] = [
      settings('general', 'General', 'general'),
      settings('accounts', 'Accounts', 'accounts'),
      settings('keys', 'Keys', 'accounts'),
      settings('env', 'Env vars', 'accounts'),
      settings('agents', 'Agents', 'agents'),
      settings('rules', 'Shared rules', 'agents'),
      settings('skills', 'Skills', 'agents'),
      settings('threads', 'Threads', 'threads'),
      settings('trash', 'Trash', 'threads'),
      settings('machines', 'Machines', 'machines'),
      settings('hub', 'Hub', 'hub'),
      { id: 'settings:usage', label: 'Usage', run: () => go({ kind: 'usage' }) },
    ]
    for (const s of settingsPages) {
      if (matches(s.label, 'Settings')) out.push({ ...s, section: 'Settings', hint: 'Settings', icon: 'settings' })
    }

    const cur = route().kind === 'thread' ? (route() as { id: string }).id : undefined
    const open = cur ? state.threads[cur] : undefined
    if (open) {
      let index = 0
      for (const item of threadActions(open, (m) => pushToast(m))) {
        if (typeof item === 'string' || 'heading' in item) continue
        if (!matches(item.label, item.hint)) continue
        out.push({
          id: `thread-action:${index++}`,
          section: 'Thread actions',
          label: item.label,
          hint: item.hint || undefined,
          disabled: item.disabled,
          run: item.onSelect,
        })
      }
    }
    const threads = Object.values(state.threads)
      .filter((t) => !t.hidden_at)
      .sort((a, b) => Number(b.status === 'waiting') - Number(a.status === 'waiting') || b.updated_at - a.updated_at)
    for (const t of threads) {
      const proj = state.projects[t.project]?.name ?? ''
      if (!matches(t.title, proj, t.agent)) continue
      const shown = shownStatus(liveStatus(t), unread(t), t.id === cur, !!t.settled_at)
      const word = statusWord(shown)
      out.push({
        id: `t:${t.id}`,
        section: 'Threads',
        label: t.title,
        hint: [proj, word || ago(t.updated_at)].filter(Boolean).join(' · '),
        status: shown,
        run: () => go({ kind: 'thread', id: t.id }),
      })
      if (out.length >= 40) break
    }

    const projects = Object.values(state.projects).sort((a, b) => a.name.localeCompare(b.name))
    for (const p of projects) {
      if (!matches(p.name, ...p.repos.map((r) => r.name))) continue
      out.push({
        id: `p:${p.id}`,
        section: 'Projects',
        label: p.name,
        hint: p.repos.length ? p.repos.map((r) => r.name).join(', ') : 'Project settings',
        icon: 'project',
        project: p,
        run: () => go({ kind: 'project', id: p.id }),
      })
    }

    return out
  })

  createEffect(() => {
    const len = entries().length
    if (selected() >= len) setSelected(Math.max(0, len - 1))
  })

  const runSelected = (item?: PaletteEntry) => {
    const target = item ?? entries()[selected()]
    if (!target || target.disabled) return
    setPaletteOpen(false)
    target.run()
  }

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      setPaletteOpen(false)
    } else if (e.key === 'ArrowDown') {
      e.preventDefault()
      setSelected((i) => (entries().length ? (i + 1) % entries().length : 0))
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      setSelected((i) => (entries().length ? (i - 1 + entries().length) % entries().length : 0))
    } else if (e.key === 'Enter') {
      e.preventDefault()
      runSelected()
    }
  }

  const renderIcon = (e: PaletteEntry) => {
    if (e.status) return <StatusMark status={e.status} />
    if (e.project?.icon) return <ProjectIcon project={e.project} size={14} />
    switch (e.icon) {
      case 'new':
        return <SquarePen size={14} class="shrink-0 text-mute" />
      case 'project-new':
        return <FolderPlus size={14} class="shrink-0 text-mute" />
      case 'project':
        return <Folder size={14} class="shrink-0 text-mute" />
      case 'settings':
        return <SettingsIcon size={14} class="shrink-0 text-mute" />
      case 'sidebar':
        return <PanelLeft size={14} class="shrink-0 text-mute" />
      case 'theme':
        return <SunMoon size={14} class="shrink-0 text-mute" />
      default:
        return null
    }
  }

  return (
    <Show when={paletteOpen()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex items-start justify-center bg-scrim px-4 pt-[12vh] backdrop-blur-[1px]"
          onClick={() => setPaletteOpen(false)}
        >
          <div
            role="dialog"
            aria-label="Quick switcher"
            data-ui="command-palette"
            class="flex max-h-[65vh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-line shadow-[var(--shadow)]"
            onClick={(e) => e.stopPropagation()}
            onKeyDown={onKeyDown}
          >
            <label class="flex h-11 shrink-0 items-center gap-2.5 border-b border-line px-3.5 text-mute">
              <Search size={15} class="shrink-0" />
              <input
                data-ui="input"
                ref={inputRef}
                class="min-w-0 flex-1 bg-transparent text-[14px] text-ink placeholder:text-faint"
                placeholder="Jump to a thread, project, or action…"
                value={query()}
                onInput={(e) => {
                  setQuery(e.currentTarget.value)
                  setSelected(0)
                }}
              />
              <kbd class="rounded-sm border border-line px-1.5 py-0.5 font-mono text-[11px] text-faint">Esc</kbd>
            </label>
            <div class="min-h-0 flex-1 overflow-y-auto p-1.5">
              <For each={entries()} fallback={<div class="px-3 py-6 text-center text-[13px] text-faint">Nothing matches.</div>}>
                {(item, idx) => {
                  const showHeading = () => idx() === 0 || entries()[idx() - 1]?.section !== item.section
                  return (
                    <>
                      <Show when={showHeading()}>
                        <div class="px-2.5 pt-2 pb-1 text-[11px] font-medium text-faint">{item.section}</div>
                      </Show>
                      <button
                        data-ui="button"
                        type="button"
                        class="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[13px] disabled:opacity-40"
                        classList={{
                          'bg-ink/[0.07] text-ink': selected() === idx(),
                          'text-ink/85 hover:bg-ink/[0.04]': selected() !== idx(),
                        }}
                        disabled={item.disabled}
                        onMouseEnter={() => setSelected(idx())}
                        onClick={() => runSelected(item)}
                      >
                        {renderIcon(item)}
                        <span class="min-w-0 flex-1 truncate font-medium">{item.label}</span>
                        <Show when={item.hint}>
                          <span class="shrink-0 truncate text-[12px] text-mute">{item.hint}</span>
                        </Show>
                      </button>
                    </>
                  )
                }}
              </For>
            </div>
            <div class="border-t border-line px-3.5 py-2 text-[11.5px] text-faint max-sm:hidden">↑↓ navigate · Enter open</div>
          </div>
        </div>
      </Portal>
    </Show>
  )
}
