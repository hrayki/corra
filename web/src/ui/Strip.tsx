import { For, Show, createMemo } from 'solid-js'
import PanelLeftOpen from '~glyph/sidebar-simple'
import Search from '~glyph/magnifying-glass'
import Settings from '~glyph/gear-six'
import SquarePen from '~glyph/note-pencil'
import type { Thread } from '../proto/Thread'
import { setPaletteOpen } from '../lib/dialogs'
import { ago } from '../lib/format'
import { keyLabel } from '../lib/keymap'
import { toggleSidebar } from '../lib/layout'
import { isManager, managers, projectList } from '../lib/managers'
import { monograms } from '../lib/monogram'
import { go, route } from '../lib/nav'
import { ask, families, kin, listedStatus } from '../lib/lists'
import { hasOwnRow } from '../lib/nested'
import { byProject } from '../lib/order'
import { href } from '../lib/route'
import { state, threadWord } from '../lib/state'
import { mostUrgent, statusTone, statusWord, working, type Shown } from '../lib/status'
import { ProjectIcon, hueOf } from './icons'
import { Menu, type MenuItem } from './menus'
import { StatusMark } from './status'
import { ThreadMark } from './agentmark'
import { UsageMeter } from './UsagePopover'

const button = 'flex size-9 shrink-0 items-center justify-center rounded-lg text-sidebar-mute hover:bg-ink/[0.06] hover:text-sidebar-text'

export function Strip() {
  const current = () => {
    const r = route()
    return r.kind === 'thread' ? r.id : undefined
  }
  const shown = (t: Thread) => listedStatus(t, current())
  const marks = createMemo(() => monograms([...projectList().map((p) => p.name), 'Other']))
  const groups = createMemo(() => {
    const { children } = kin()
    const asking = ask(current())
    return byProject(
      families().open.filter((t) => !isManager(t)),
      Object.values(state.threads),
      state.sent,
      (t) => state.projects[t.project]?.name ?? 'Other',
    ).map((g) => ({
      ...g,
      project: projectList().find((p) => p.name === g.name),
      threads: g.open.flatMap((t) => [t, ...(children.get(t.id) ?? []).filter((k) => hasOwnRow(k, asking))]),
    }))
  })
  const names = createMemo(() => groups().map((g) => g.name))
  const Tile = (props: { name: string }) => {
    const group = () => groups().find((g) => g.name === props.name)
    const threads = () => group()?.threads ?? []
    const project = () => group()?.project
    const mark = (): Shown => {
      const all = threads().map(shown)
      return mostUrgent(all) ?? (all.some(working) ? 'running' : 'idle')
    }
    const here = () => {
      const r = route()
      return threads().some((t) => t.id === current()) || (r.kind === 'project' && r.id === project()?.id)
    }
    const items = (): MenuItem[] => {
      const p = project()
      return [
        { heading: props.name },
        ...threads().map((t) => ({
          label: t.title,
          icon: <StatusMark status={shown(t)} />,
          tail: <span class={statusTone[shown(t)] || 'text-faint'}>{threadWord(t, shown(t)) || ago(t.updated_at)}</span>,
          current: t.id === current(),
          onSelect: () => go({ kind: 'thread', id: t.id }),
        })),
        ...(p
          ? ([
              'sep',
              { label: 'New thread', onSelect: () => go({ kind: 'new', project: p.name }) },
              { label: 'Project settings', onSelect: () => go({ kind: 'project', id: p.id }) },
            ] as MenuItem[])
          : []),
      ]
    }
    return (
      <Menu
        label={[props.name, statusWord(mark())].filter(Boolean).join(': ')}
        side="right"
        items={items()}
        class={`relative flex size-8 shrink-0 items-center justify-center rounded-lg border bg-raised text-[11.5px] font-semibold hover:border-faint hover:text-sidebar-text ${here() ? 'border-faint text-sidebar-text' : 'border-sidebar-border text-sidebar-mute'}`}
      >
        <Show
          when={project()?.icon}
          fallback={
            <span class="project-tile size-full rounded-[7px]" style={{ '--hue': hueOf(props.name) }}>
              {marks().get(props.name)}
            </span>
          }
        >
          <ProjectIcon project={project()} size={18} />
        </Show>
        <Show when={mark() !== 'idle'}>
          <span class="absolute -top-1.5 -right-1.5 flex size-3.5 rounded-full bg-[var(--sidebar-bg)]">
            <StatusMark status={mark()} />
          </span>
        </Show>
      </Menu>
    )
  }
  return (
    <div data-ui="sidebar" class="hidden h-full w-12 shrink-0 flex-col items-center border-r border-sidebar-border md:flex">
      <div class="flex shrink-0 flex-col items-center gap-0.5 py-2.5">
        <a href={href({ kind: 'home' })} aria-label="Corra" class="flex size-9 items-center justify-center rounded-lg">
          <img src="/favicon.svg" alt="" class="size-[22px]" />
        </a>
        <a href={href({ kind: 'new' })} class={button} aria-label="New thread" title="New thread">
          <SquarePen size={16} />
        </a>
        <button
          data-ui="button"
          type="button"
          class={button}
          aria-label="Find a thread"
          title={`Find a thread (${keyLabel('mod+k')})`}
          onClick={() => setPaletteOpen(true)}
        >
          <Search size={16} />
        </button>
        <UsageMeter />
      </div>
      <nav
        aria-label="Projects"
        class="no-scrollbar flex min-h-0 w-full flex-1 flex-col items-center gap-2 overflow-y-auto border-t border-sidebar-border/60 py-3"
      >
        <Show when={managers().length}>
          <For each={managers()}>
            {(t) => (
              <a
                href={href({ kind: 'thread', id: t.id })}
                aria-label={[t.title, statusWord(shown(t))].filter(Boolean).join(': ')}
                title={t.title}
                aria-current={t.id === current() ? 'page' : undefined}
                class="relative flex size-9 shrink-0 items-center justify-center rounded-full"
                classList={{ 'bg-ink/[0.07]': t.id === current() }}
              >
                <ThreadMark t={t} status={shown(t)} size={30} />
              </a>
            )}
          </For>
          <span class="my-1 h-px w-5 shrink-0 bg-sidebar-border" />
        </Show>
        <For each={names()}>{(name) => <Tile name={name} />}</For>
      </nav>
      <a href={href({ kind: 'settings' })} class={`${button} my-1`} aria-label="Settings" title="Settings">
        <Settings size={16} />
      </a>
      <div class="flex h-[52px] w-full shrink-0 items-center justify-center border-t border-sidebar-border">
        <button
          data-ui="button"
          type="button"
          class={button}
          aria-label="Show the sidebar"
          title={`Show the sidebar (${keyLabel('mod+b')})`}
          onClick={() => toggleSidebar(false)}
        >
          <PanelLeftOpen size={16} />
        </button>
      </div>
    </div>
  )
}
