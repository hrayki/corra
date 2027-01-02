import { For, Show, createEffect, createMemo, createSignal, onCleanup, untrack } from 'solid-js'
import { Portal } from 'solid-js/web'
import Search from '~glyph/magnifying-glass'
import SquarePen from '~glyph/note-pencil'
import FolderPlus from '~glyph/folder-plus'
import SettingsIcon from '~glyph/gear-six'
import Folder from '~glyph/folder'
import SunMoon from '~glyph/circle-half'
import PanelLeft from '~glyph/sidebar-simple'
import Trash from '~glyph/trash'
import X from 'lucide-solid/icons/x'
import { kin, listedStatus, listedWord, starterOf } from '../lib/lists'
import { from } from '../lib/spot'
import { state, threadHarness } from '../lib/state'
import { paletteOpen, setPaletteOpen } from '../lib/dialogs'
import { projectLabel } from '../lib/machines'
import { projectList } from '../lib/managers'
import { go, route } from '../lib/nav'
import type { Shown } from '../lib/status'
import { ago } from '../lib/format'
import { toggleSidebar } from '../lib/layout'
import { computers, threadCount } from '../lib/outside'
import { choice, putOn, setChoice, takeOffTheme, theme, themes, type ThemeChoice } from '../lib/theme'
import { StatusMark } from './status'
import { threadActions } from './actions'
import { pushToast } from '../lib/toast'
import { createMessageSearch, markedWords, setPassage } from '../lib/search'
import { ProjectIcon } from './icons'
import { keepsTab } from './modal'
import type { Project } from '../proto/Project'
import type { SearchHit } from '../proto/SearchHit'
import type { Thread } from '../proto/Thread'
import { keyLabel } from '../lib/keymap'

type PaletteEntry = {
  id: string
  section: string
  label: string
  hint?: string
  status?: Shown
  icon?: 'new' | 'project-new' | 'project' | 'settings' | 'sidebar' | 'theme'
  project?: Project
  disabled?: boolean
  message?: { thread: Thread; hit: SearchHit; first: boolean }
  run: () => void
}

const optionId = (id: string) => `palette-${id}`

const speaker = (thread: Thread, hit: SearchHit) => {
  if (hit.who === 'user') return 'You'
  if (hit.who === 'thread') return 'Another thread'
  return hit.agent ? threadHarness(thread.id).name : 'Agent'
}

export function CommandPalette(props: { initial: () => string }) {
  const [query, setQuery] = createSignal(props.initial())
  const [picked, setPicked] = createSignal<string | null>(null)
  const [entering, setEntering] = createSignal<{ row: string | null } | null>(null)
  const { messages, answered, search } = createMessageSearch()
  let inputRef: HTMLInputElement | undefined
  let list: HTMLDivElement | undefined

  createEffect(() => search(query()))
  queueMicrotask(() => {
    inputRef?.focus()
    inputRef?.setSelectionRange(query().length, query().length)
  })

  const [seen, setSeen] = createSignal(window.visualViewport?.height)
  const measure = () => setSeen(window.visualViewport?.height)
  window.visualViewport?.addEventListener('resize', measure)
  onCleanup(() => window.visualViewport?.removeEventListener('resize', measure))

  const named = createMemo<PaletteEntry[]>(() => {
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
    ]
    if (themes().length > 1) {
      actions.push({
        id: 'act:theme',
        section: 'Actions',
        label: 'Next theme',
        hint: theme().name,
        icon: 'theme',
        run: () => {
          const all = themes()
          putOn(all[(all.findIndex((t) => t.id === theme().id) + 1) % all.length])
        },
      })
    }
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
        hint: { auto: 'Auto', light: 'Light', dark: 'Dark' }[choice()],
        icon: 'theme',
        run: () => {
          const order: ThemeChoice[] = ['auto', 'light', 'dark']
          setChoice(order[(order.indexOf(choice()) + 1) % order.length])
        },
      })
    }
    if (q && computers().length) {
      const waiting = computers().reduce((n, m) => n + (m.outside?.count ?? 0), 0)
      actions.push({
        id: 'act:bring',
        section: 'Actions',
        label: 'Bring in threads',
        hint: waiting ? `Import ${threadCount(waiting)}` : 'Import',
        icon: 'settings',
        run: () => go({ kind: 'settings', page: 'threads' }),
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
      .sort(
        (a, b) =>
          Number(b.status === 'waiting') - Number(a.status === 'waiting') ||
          Number(kin().nested.has(a.id)) - Number(kin().nested.has(b.id)) ||
          b.updated_at - a.updated_at,
      )
    for (const t of threads) {
      const proj = projectLabel(t.project) ?? ''
      const starter = starterOf(t)
      if (!matches(t.title, proj, t.agent, starter?.title)) continue
      const shown = listedStatus(t, cur)
      if (starter && !q && shown === 'idle') continue
      const word = listedWord(t, shown)
      out.push({
        id: `t:${t.id}`,
        section: 'Threads',
        label: t.title,
        hint: [starter ? `for ${starter.title}` : proj, word || ago(t.updated_at)].filter(Boolean).join(' · '),
        status: shown,
        run: () => go({ kind: 'thread', id: t.id }),
      })
      if (out.length >= 40) break
    }

    const projects = projectList().sort((a, b) => a.name.localeCompare(b.name))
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

  const said = createMemo<PaletteEntry[]>(() => {
    const found = messages()
    if (found.state !== 'found') return []
    return found.threads.flatMap(({ thread: id, hits }) => {
      const thread = state.threads[id]
      if (!thread) return []
      return hits.map((hit, i) => ({
        id: `m:${id}:${hit.seq}`,
        section: 'Messages',
        label: thread.title,
        message: { thread, hit, first: i === 0 },
        run: () => {
          setPassage({ thread: id, seq: hit.seq, words: markedWords(hit.context) })
          go({ kind: 'thread', id })
        },
      }))
    })
  })

  const entries = createMemo(() => new Map([...named(), ...said()].map((e) => [e.id, e])))
  const ids = createMemo(() => [...entries().keys()])
  const selected = () => {
    const id = picked()
    return id !== null && entries().has(id) ? id : ids()[0]
  }

  const runSelected = (id = selected()) => {
    const target = entries().get(id)
    if (!target || target.disabled) return
    setPaletteOpen(false)
    from(undefined, target.run)
  }

  const enter = () => {
    const id = selected()
    if (answered() || (id && !entries().get(id)?.message)) runSelected()
    else setEntering({ row: picked() })
  }
  createEffect(() => {
    const waiting = entering()
    if (!waiting || !answered()) return
    setEntering(null)
    untrack(() => {
      const row = waiting.row ?? ids()[0]
      if (row && entries().has(row)) runSelected(row)
    })
  })

  const move = (by: 1 | -1) => {
    setEntering(null)
    const all = ids()
    if (!all.length) return
    const id = all[(all.indexOf(selected()) + by + all.length) % all.length]
    setPicked(id)
    const el = list?.querySelector(`[data-entry="${CSS.escape(id)}"]`)
    if (id === all[0]) list?.scrollTo({ top: 0 })
    else el?.scrollIntoView({ block: 'nearest' })
  }

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.isComposing) return
    if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      setPaletteOpen(false)
    } else if (e.key === 'ArrowDown') {
      e.preventDefault()
      move(1)
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      move(-1)
    } else if (e.key === 'Enter') {
      e.preventDefault()
      enter()
    }
  }

  const note = () => {
    const m = messages()
    if (m.state === 'failed') return `Couldn't search messages: ${m.why}`
    if (m.state === 'found' && m.indexed !== undefined) return `Still reading older messages, ${m.indexed}% done`
    return ''
  }
  const empty = () => {
    const m = messages()
    if (m.state === 'waiting') return 'Searching messages…'
    if (m.state === 'failed') return 'No titles match.'
    return note() ? 'Nothing matches yet.' : 'Nothing matches.'
  }

  const renderIcon = (e: PaletteEntry) => {
    if (e.status) return <StatusMark status={e.status} />
    if (e.project) return <ProjectIcon project={e.project} size={16} />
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

  const row = 'flex w-full rounded-lg px-2.5 text-left text-[13px] disabled:opacity-40'
  const tint = (id: string) => ({
    'bg-ink/[0.07] text-ink': selected() === id,
    'text-ink/85': selected() !== id,
  })

  const Named = (props: { entry: PaletteEntry }) => (
    <button
      data-ui="button"
      type="button"
      role="option"
      tabindex="-1"
      id={optionId(props.entry.id)}
      aria-selected={selected() === props.entry.id}
      data-entry={props.entry.id}
      class={`${row} items-center gap-2.5 py-2 max-md:py-3`}
      classList={tint(props.entry.id)}
      disabled={props.entry.disabled}
      onPointerMove={() => setPicked(props.entry.id)}
      onClick={() => runSelected(props.entry.id)}
    >
      {renderIcon(props.entry)}
      <span class="min-w-0 flex-1 truncate font-medium">{props.entry.label}</span>
      <Show when={props.entry.hint}>
        <span class="max-w-1/2 min-w-0 truncate text-[12px] text-mute">{props.entry.hint}</span>
      </Show>
    </button>
  )

  const Said = (props: { id: string; message: NonNullable<PaletteEntry['message']> }) => {
    const thread = () => props.message.thread
    const hit = () => props.message.hit
    const shown = () => listedStatus(thread())
    return (
      <button
        data-ui="button"
        type="button"
        role="option"
        tabindex="-1"
        id={optionId(props.id)}
        aria-selected={selected() === props.id}
        data-entry={props.id}
        class={`${row} flex-col gap-0.5 pb-1 max-md:py-2.5`}
        classList={{ ...tint(props.id), 'pt-1.5': props.message.first, 'pt-1': !props.message.first }}
        onPointerMove={() => setPicked(props.id)}
        onClick={() => runSelected(props.id)}
      >
        <Show when={props.message.first}>
          <span class="flex w-full items-center gap-2.5">
            <Show when={thread().hidden_at} fallback={<StatusMark status={shown()} />}>
              <Trash size={13} class="w-3.5 shrink-0 text-faint" aria-label="In the trash" />
            </Show>
            <span dir="auto" class="min-w-0 flex-1 truncate text-start font-medium">
              {thread().title}
            </span>
            <span class="max-w-2/5 shrink-0 truncate text-[12px] text-mute">{projectLabel(thread().project)}</span>
          </span>
        </Show>
        <span class="flex w-full items-baseline gap-2.5 pl-6 text-[12.5px] leading-[1.45] text-mute">
          <span
            dir="auto"
            class={`min-w-0 flex-1 text-start wrap-anywhere ${props.message.first ? 'line-clamp-2' : 'line-clamp-1 max-sm:line-clamp-2'}`}
          >
            <bdi class="font-medium text-ink/75">{speaker(thread(), hit())}: </bdi>
            <For each={hit().context}>{(p) => (p.marked ? <mark class="rounded-[3px] bg-warn/25 text-ink">{p.text}</mark> : p.text)}</For>
          </span>
          <span class="num shrink-0 text-[12px] text-faint">{ago(hit().ts)}</span>
        </span>
      </button>
    )
  }

  return (
    <Show when={paletteOpen()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex items-start justify-center bg-scrim px-4 pt-[12vh] backdrop-blur-[1px] max-sm:px-2 max-sm:pt-2"
          onClick={() => setPaletteOpen(false)}
        >
          <div
            ref={keepsTab}
            role="dialog"
            aria-label="Quick switcher"
            data-ui="command-palette"
            class="flex h-[76vh] max-h-[36rem] w-full max-w-xl flex-col overflow-hidden rounded-2xl border border-line shadow-[var(--shadow)] max-sm:h-[calc(var(--seen)-1rem)] max-sm:max-h-none"
            style={{ '--seen': `${seen() ?? window.innerHeight}px` }}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={onKeyDown}
          >
            <div role="search" class="flex h-11 shrink-0 items-center gap-2.5 border-b border-line pl-3.5 text-mute sm:pr-3.5">
              <Search size={15} class="shrink-0" aria-hidden="true" />
              <input
                data-ui="input"
                ref={inputRef}
                class="min-w-0 flex-1 bg-transparent text-[14px] text-ink placeholder:text-faint max-md:text-[16px]"
                placeholder="Find a thread, message, project or action"
                role="combobox"
                aria-label="Find a thread, message, project or action"
                aria-expanded="true"
                aria-controls="palette-list"
                aria-activedescendant={selected() ? optionId(selected()) : undefined}
                autocomplete="off"
                spellcheck={false}
                enterkeyhint="go"
                value={query()}
                onInput={(e) => {
                  setQuery(e.currentTarget.value)
                  setPicked(null)
                  setEntering(null)
                  list?.scrollTo({ top: 0 })
                }}
              />
              <kbd class="rounded-sm border border-line px-1.5 py-0.5 font-mono text-[11px] text-faint max-sm:hidden">Esc</kbd>
              <button
                data-ui="button"
                type="button"
                aria-label="Close"
                title="Close"
                class="flex size-11 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/5 hover:text-ink sm:hidden"
                onClick={() => setPaletteOpen(false)}
              >
                <X size={16} />
              </button>
            </div>
            <div ref={list} id="palette-list" role="listbox" aria-label="Results" class="relative min-h-0 flex-1 overflow-y-auto p-1.5">
              <For
                each={ids()}
                fallback={
                  <div class="px-3 py-6 text-center text-[13px] text-mute" classList={{ 'appear-late': messages().state === 'waiting' }}>
                    {empty()}
                  </div>
                }
              >
                {(id, at) => {
                  const entry = createMemo<PaletteEntry>((was) => entries().get(id) ?? was!)
                  const heading = () => at() === 0 || entries().get(ids()[at() - 1])?.section !== entry().section
                  return (
                    <>
                      <Show when={heading()}>
                        <div class="px-2.5 pt-2 pb-1 text-[11px] font-medium text-faint">{entry().section}</div>
                      </Show>
                      <Show when={entry().message} fallback={<Named entry={entry()} />}>
                        {(m) => <Said id={id} message={m()} />}
                      </Show>
                    </>
                  )
                }}
              </For>
            </div>
            <div class="flex gap-3 border-t border-line px-3.5 py-2 text-[11.5px] text-faint" classList={{ 'max-sm:hidden': !note() }}>
              <span class="max-sm:hidden">↑↓ navigate · Enter open</span>
              <span role="status" class="ml-auto min-w-0 truncate text-mute" title={note()}>
                {note()}
              </span>
            </div>
          </div>
        </div>
      </Portal>
    </Show>
  )
}
