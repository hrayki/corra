import { For, Match, Show, Switch, createEffect, createMemo, createSignal, lazy, onCleanup, onMount, untrack, type JSX } from 'solid-js'
import Plus from 'lucide-solid/icons/plus'
import SquarePen from '~glyph/note-pencil'
import PanelLeftClose from '~glyph/sidebar-simple'
import Settings from '~glyph/gear-six'
import Search from '~glyph/magnifying-glass'
import ChevronUp from 'lucide-solid/icons/chevron-up'
import MessageSquareText from '~glyph/chat-text'
import Pin from '~glyph/push-pin'
import ArrowBigUp from 'lucide-solid/icons/arrow-big-up'
import FolderPlus from '~glyph/folder-plus'
import SlidersHorizontal from '~glyph/sliders-horizontal'
import ChartColumn from '~glyph/chart-bar'
import { harnessOf, loaded, state } from '../lib/state'
import { pushToast } from '../lib/toast'
import { openPaletteWith, setPaletteOpen } from '../lib/dialogs'
import type { Thread } from '../proto/Thread'
import type { Machine } from '../proto/Machine'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { ThreadMark, Doing, DoingLine } from './agentmark'
import { NoProjects } from './NewThread'
import { toOffer } from '../lib/outside'
import { ProjectIcon, ProviderIcon } from './icons'
import { StatusMark } from './status'
import { ThreadHover, closeThreadHover, threadHover } from './ThreadHover'
import { contextMenu } from './menus'
import { HubRow } from './HubNotice'
import { atBottom } from '../lib/bottom'
import { UsageMeter } from './UsagePopover'
import { LazyPane } from './controls'
import { lazyPart } from '../lib/version'
import { threadActions } from './actions'
import { ago } from '../lib/format'
import { backCloses, go, route } from '../lib/nav'
import { isLooking, markSeen } from '../lib/seen'
import { toggleSidebar } from '../lib/layout'
import { mostUrgent, needsYou, toneText, working, type Shown } from '../lib/status'
import { paired, providerLabel } from '../lib/catalog'
import { hints, jumpKeys, jumpNeedsShift } from '../lib/jump'
import { byProject } from '../lib/order'
import { waitingWord } from '../lib/now'
import { prefs } from '../lib/prefs'
import { machineLook, ownFolder, projectMachine, threadPlace } from '../lib/machines'
import { ask, atWorkUnder, kin, listedStatus, liveOf } from '../lib/lists'
import { isManager, managers, projectList } from '../lib/managers'
import { familySettled, groupLine, hasOwnRow, nestUnder, startedBy, unfold, type Unfolded } from '../lib/nested'
import { setPanel, windowWidth } from '../lib/panel'
import { href } from '../lib/route'
import { keyLabel } from '../lib/keymap'
import { clampScroll, scrollFor, type VirtualSpan } from '../lib/virtual'

const OutsideCard = lazy(lazyPart(() => import('./OutsideCard').then((m) => ({ default: m.OutsideCard }))))
const UpdateButton = lazy(lazyPart(() => import('./UpdateButton').then((m) => ({ default: m.UpdateButton }))))

const SHOWN = 6
const NAV_TOP = 4
const NAV_BOTTOM = 16
const BLOCK_GAP = 8
const OVERSCAN = 320
const LINE = 20
const FILTERS_AFTER_MS = 100

const headBtn = 'flex size-9 shrink-0 items-center justify-center rounded-lg text-sidebar-mute hover:bg-ink/[0.06] hover:text-sidebar-text'

type Place = 'thread' | 'folder' | 'project'

type Group = { line: string; live: boolean; open: boolean; owns: boolean }

type FlatItem = {
  key: string
  kind: 'row' | 'more' | 'all'
  offset: number
  top: number
  height: number
  thread?: Thread
  nested?: boolean
  group?: Group
  quiet?: boolean
  finished?: boolean
  separator?: boolean
  place?: Place
  foldKey?: string
  hidden?: number
  openMore?: boolean
}

type BlockLayout = {
  key: string
  kind: 'managers' | 'pinned' | 'group'
  groupKey?: string
  foldKey?: string
  top: number
  height: number
  headerKey: string
  childrenHeight: number
  items: FlatItem[]
}

type NavLayout = {
  blocks: BlockLayout[]
  blockMap: Map<string, BlockLayout>
  itemMap: Map<string, FlatItem>
  spanMap: Map<string, VirtualSpan>
  order: string[]
  height: number
}

type SettledLayout = {
  items: FlatItem[]
  itemMap: Map<string, FlatItem>
  order: string[]
  total: number
}

type View = { top: number; height: number }

function useView(get: () => HTMLElement | undefined) {
  const [view, setView] = createSignal<View>({ top: 0, height: 0 })
  const sync = () => {
    const el = get()
    if (!el) return
    const top = el.scrollTop
    const height = el.clientHeight
    const cur = untrack(view)
    if (cur.top !== top || cur.height !== height) setView({ top, height })
  }
  onMount(() => {
    const el = get()
    if (!el) return
    const ro = new ResizeObserver(sync)
    ro.observe(el)
    onCleanup(() => ro.disconnect())
    sync()
  })
  return { view, sync }
}

function nearView(view: View, top: number, height: number) {
  return top + height > view.top - OVERSCAN && top < view.top + (view.height || 800) + OVERSCAN
}

function showSpan(el: HTMLElement, span: VirtualSpan, sync: () => void) {
  const viewport = el.clientHeight || 800
  const top = clampScroll(scrollFor(span, el.scrollTop, viewport), el.scrollHeight, viewport)
  if (Math.abs(top - el.scrollTop) > 0.5) el.scrollTop = top
  sync()
}

export function Sidebar() {
  onMount(() => {
    void UpdateButton.preload().catch((e) => console.warn('could not load the update button early', e))
  })
  const [typed, setTyped] = createSignal('')
  const [q, setQ] = createSignal('')
  let filters: ReturnType<typeof setTimeout> | undefined
  const type = (text: string) => {
    setTyped(text)
    clearTimeout(filters)
    if (text.trim()) filters = setTimeout(() => setQ(text), FILTERS_AFTER_MS)
    else setQ(text)
  }
  onCleanup(() => clearTimeout(filters))
  const [settledOpen, setSettledOpen] = createSignal(false)
  const [more, setMore] = createSignal<Record<string, boolean>>({})
  const [folded, setFoldedRaw] = createSignal(prefs.sidebarFolded.get())
  const setFolded = (f: (old: Record<string, boolean>) => Record<string, boolean>) => {
    const next = f(folded())
    setFoldedRaw(next)
    prefs.sidebarFolded.set(next)
  }
  const searching = () => !!q().trim()
  const foldedNow = (g: { foldKey: string }) => !searching() && !!folded()[g.foldKey]
  const current = () => {
    const r = route()
    return r.kind === 'thread' ? r.id : undefined
  }
  const threads = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return Object.values(state.threads).filter((t) => !t.hidden_at && (!needle || t.title.toLowerCase().includes(needle)))
  })
  const projectName = (t: Thread) => state.projects[t.project]?.name ?? 'Other'
  createEffect(() => {
    const id = current()
    const t = id ? state.threads[id] : undefined
    if (!t || t.status !== 'idle' || !isLooking() || !t.last_reply_seq) return
    untrack(() => markSeen(t))
  })
  const shown = (t: Thread) => listedStatus(t, current())
  const nest = createMemo(() => (searching() ? nestUnder(threads()) : kin()))
  const childrenOf = (t: Thread) => nest().children.get(t.id) ?? []
  const settledFamily = (t: Thread) => familySettled(t, childrenOf(t), ask(current()))
  const [unfoldedIds, setUnfoldedIds] = createSignal<string[]>([])
  const unfolded = createMemo<Map<string, Unfolded>>(
    (was) => new Map(unfoldedIds().map((id) => [id, unfold(atWorkUnder(id), liveOf, was.get(id))])),
    new Map(),
  )
  const toggleGroup = (id: string) => setUnfoldedIds((ids) => (ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id]))
  const groupOf = (t: Thread) => {
    if (searching()) return []
    return (
      unfolded()
        .get(t.id)
        ?.group.flatMap((id) => state.threads[id] ?? []) ?? atWorkUnder(t.id)
    )
  }
  const rowsUnder = (t: Thread) => {
    const kids = childrenOf(t)
    if (searching()) return kids
    const rows =
      unfolded()
        .get(t.id)
        ?.rows.flatMap((id) => state.threads[id] ?? []) ?? []
    const listed = new Set(rows.map((k) => k.id))
    return [...rows, ...kids.filter((k) => !listed.has(k.id) && hasOwnRow(k, ask(current())))]
  }
  const topLevel = (t: Thread) => !isManager(t) && !nest().nested.has(t.id)
  const managing = createMemo(() => {
    const listed = new Set(threads().map((t) => t.id))
    return managers().filter((t) => listed.has(t.id))
  })
  const pinned = createMemo(() =>
    threads()
      .filter((t) => t.pinned_at && topLevel(t))
      .sort((a, b) => (b.pinned_at ?? 0) - (a.pinned_at ?? 0) || b.created_at - a.created_at),
  )
  const groups = createMemo(() => {
    const top = threads().filter((t) => !t.pinned_at && topLevel(t) && !settledFamily(t))
    const own = (t: Thread) => needsYou(shown(t)) || t.id === current()
    const keep = (t: Thread) => own(t) || childrenOf(t).some(own)
    return byProject(top, Object.values(state.threads), state.sent, projectName).map(({ name, open }) => {
      const all = open.flatMap((t) => [t, ...childrenOf(t)])
      const active = all.find((t) => t.id === current())
      return {
        key: `project:${name}`,
        foldKey: name,
        name,
        keep,
        flag: mostUrgent(all.map(shown)),
        open,
        hasCurrent: !!active,
        currentTitle: active?.title,
      }
    })
  })
  const projectGroups = createMemo(() => new Map(groups().map((g) => [g.key, g])))
  const activeBlockKey = createMemo(() => {
    const g = groups().find((x) => x.hasCurrent)
    return g ? `group:${g.key}` : undefined
  })
  const settled = createMemo(() =>
    threads()
      .filter((t) => !t.pinned_at && topLevel(t) && settledFamily(t))
      .sort((a, b) => (b.settled_at ?? b.updated_at) - (a.settled_at ?? a.updated_at) || b.created_at - a.created_at),
  )
  const onHome = () => route().kind === 'home'
  backCloses(
    () => onHome() && settledOpen(),
    () => setSettledOpen(false),
  )
  backCloses(
    () => onHome() && typed().trim(),
    () => type(''),
  )
  const settledShown = () => (settledOpen() || !!q().trim()) && settled().length > 0
  const listedOf = (g: { foldKey: string; open: Thread[]; keep: (t: Thread) => boolean }) =>
    searching() || more()[g.foldKey] ? g.open : g.open.filter((t, i) => i < SHOWN || g.keep(t))
  const order = createMemo(() =>
    [...managing(), ...pinned(), ...groups().flatMap((g) => (foldedNow(g) ? [] : listedOf(g)))].slice(0, 9).map((t) => t.id),
  )
  const num = (t: Thread) => order().indexOf(t.id) + 1 || undefined
  const shortcutIds = createMemo(() => new Set(order()))
  onCleanup(jumpKeys(order, (id) => go({ kind: 'thread', id: id })))
  const hubProject = (name: string) => projectList().find((p) => p.name === name)
  const noProjects = () => projectList().length === 0
  const empty = () => loaded() && managing().length === 0 && pinned().length === 0 && groups().length === 0

  const narrow = () => windowWidth() < 768
  const headerHeight = () => (narrow() ? 44 : 36)
  const rowHeight = (quiet: boolean, group?: Group) => (narrow() ? 44 : 36) + (quiet ? 0 : LINE) + (group?.owns ? LINE : 0)
  const moreHeight = () => (narrow() ? 40 : 32)

  const familyItems = (list: Thread[], prefix: string, placeOf: (t: Thread) => Place) => {
    const items: FlatItem[] = []
    let offset = 0
    let first = true
    for (const t of list) {
      const separator = !first
      const together = groupOf(t)
      const status = shown(t)
      const live = together.some((k) => working(liveOf(k)))
      const group = together.length
        ? {
            line: groupLine(together, liveOf),
            live,
            open: unfolded().has(t.id),
            owns: needsYou(status) && status !== 'done',
          }
        : undefined
      const quiet = status === 'idle' && !group
      const height = rowHeight(quiet, group) + (separator ? 1 : 0)
      items.push({
        key: `${prefix}row:${t.id}`,
        kind: 'row',
        offset,
        top: offset,
        height,
        thread: t,
        nested: false,
        group,
        quiet,
        separator,
        place: placeOf(t),
      })
      offset += height
      first = false
      const inGroup = new Set(together.map((k) => k.id))
      for (const w of rowsUnder(t)) {
        const finished = shown(w) === 'idle' && !!group?.open && inGroup.has(w.id)
        const quiet = shown(w) === 'idle' && !finished
        const nestedHeight = rowHeight(quiet) + 1
        items.push({
          key: `${prefix}row:${w.id}`,
          kind: 'row',
          offset,
          top: offset,
          height: nestedHeight,
          thread: w,
          nested: true,
          finished,
          quiet,
          separator: true,
          place: w.project === t.project ? undefined : 'project',
        })
        offset += nestedHeight
      }
      if (group?.open) {
        const height = narrow() ? 44 : 32
        items.push({ key: `${prefix}all:${t.id}`, kind: 'all', offset, top: offset, height, thread: t, hidden: together.length })
        offset += height
      }
    }
    return { items, height: offset }
  }

  const navLayout = createMemo<NavLayout>(() => {
    const hh = headerHeight()
    const mh = moreHeight()
    const blocks: BlockLayout[] = []
    let y = NAV_TOP
    const addBlock = (block: BlockLayout, itemsTop: number) => {
      for (const item of block.items) item.top = itemsTop + item.offset
      blocks.push(block)
      y = block.top + block.height
    }
    if (managing().length || !searching()) {
      const fam = familyItems(managing(), '', () => 'folder')
      addBlock(
        {
          key: 'managers',
          kind: 'managers',
          top: y,
          height: 2 + hh + fam.height,
          headerKey: 'header:managers',
          childrenHeight: fam.height,
          items: fam.items,
        },
        y + 1 + hh,
      )
    }
    const pinnedList = pinned()
    if (pinnedList.length) {
      const fam = familyItems(pinnedList, '', () => 'thread')
      const top = blocks.length === 0 ? y : y + BLOCK_GAP
      const height = 2 + hh + fam.height
      addBlock(
        {
          key: 'pinned',
          kind: 'pinned',
          top,
          height,
          headerKey: 'header:pinned',
          childrenHeight: fam.height,
          items: fam.items,
        },
        top + 1 + hh,
      )
    }
    for (const g of groups()) {
      const key = g.key
      const blockKey = `group:${key}`
      const top = blocks.length === 0 ? y : y + BLOCK_GAP
      let items: FlatItem[] = []
      let childrenHeight = 0
      if (!foldedNow(g)) {
        const listed = listedOf(g)
        const fam = familyItems(listed, '', () => 'folder')
        items = fam.items
        childrenHeight = fam.height
        const hidden = g.open.length - listed.length
        if (hidden > 0 || (more()[g.foldKey] && !searching())) {
          items.push({
            key: `more:${key}`,
            kind: 'more',
            offset: childrenHeight,
            top: childrenHeight,
            height: mh,
            foldKey: g.foldKey,
            hidden,
            openMore: !!more()[g.foldKey],
          })
          childrenHeight += mh
        }
      }
      const height = 2 + hh + childrenHeight
      addBlock(
        {
          key: blockKey,
          kind: 'group',
          groupKey: key,
          foldKey: g.foldKey,
          top,
          height,
          headerKey: `header:${blockKey}`,
          childrenHeight,
          items,
        },
        top + 1 + hh,
      )
    }
    const blockMap = new Map(blocks.map((b) => [b.key, b] as const))
    const itemMap = new Map<string, FlatItem>()
    const spanMap = new Map<string, VirtualSpan>()
    const order: string[] = []
    for (const b of blocks) {
      spanMap.set(b.headerKey, { key: b.headerKey, top: b.top, size: Math.min(b.height, hh + 2) })
      order.push(b.headerKey)
      for (const it of b.items) {
        itemMap.set(it.key, it)
        spanMap.set(it.key, { key: it.key, top: it.top, size: it.height })
        order.push(it.key)
      }
    }
    const lastBlock = blocks[blocks.length - 1]
    const height = lastBlock ? lastBlock.top + lastBlock.height + NAV_BOTTOM : 0
    return { blocks, blockMap, itemMap, spanMap, order, height }
  })

  const settledLayout = createMemo<SettledLayout>(() => {
    const fam = familyItems(settled(), 'settled:', () => 'thread')
    const itemMap = new Map(fam.items.map((it) => [it.key, it] as const))
    const order = fam.items.map((it) => it.key)
    return { items: fam.items, itemMap, order, total: fam.height + 2 }
  })

  let navEl: HTMLElement | undefined
  const { view: navView, sync: syncNav } = useView(() => navEl)
  createEffect(() => {
    navLayout()
    settledOpen()
    queueMicrotask(syncNav)
  })

  const tailKey = createMemo(() => {
    const layout = navLayout()
    for (let i = layout.order.length - 1; i >= 0; i--) {
      const key = layout.order[i]
      if (layout.itemMap.get(key)?.kind === 'row') return key
    }
    return undefined
  })

  const visibleBlockKeys = createMemo(() => {
    const v = navView()
    const quick = shortcutIds()
    const tail = tailKey()
    const activeBlock = activeBlockKey()
    return navLayout()
      .blocks.filter(
        (b) =>
          b.key === activeBlock ||
          nearView(v, b.top, b.height) ||
          b.items.some((it) => (it.thread && quick.has(it.thread.id)) || it.key === tail),
      )
      .map((b) => b.key)
  })

  const ensureNav = (key: string) => {
    const span = navLayout().spanMap.get(key)
    if (span && navEl) showSpan(navEl, span, syncNav)
  }

  const navHeight = createMemo(() => navView().height)
  createEffect(() => {
    const id = current()
    navHeight()
    if (!id) return
    const block = untrack(activeBlockKey)
    const span = untrack(() => {
      const layout = navLayout()
      return layout.spanMap.get(`row:${id}`) ?? (block ? layout.spanMap.get(`header:${block}`) : undefined)
    })
    if (!span) return
    const frame = requestAnimationFrame(() => navEl && navEl.clientHeight > 0 && showSpan(navEl, span, syncNav))
    onCleanup(() => cancelAnimationFrame(frame))
  })

  const focusables = (slot: Element | null) =>
    slot
      ? [...slot.querySelectorAll<HTMLElement>('a[href], button:not([disabled]), [tabindex]:not([tabindex="-1"])')].filter(
          (el) => el.tabIndex >= 0 && el.getClientRects().length > 0,
        )
      : []

  const handleTab = (e: KeyboardEvent, scroller: HTMLElement, keys: string[], ensure: (key: string) => void) => {
    if (e.key !== 'Tab' || e.altKey || e.ctrlKey || e.metaKey) return
    const active = document.activeElement
    if (!(active instanceof HTMLElement) || !scroller.contains(active)) return
    const slot = active.closest('[data-vkey]')
    const key = slot?.getAttribute('data-vkey')
    if (!slot || !key || !scroller.contains(slot)) return
    const elements = focusables(slot)
    const at = elements.indexOf(active)
    if (at < 0) return
    const index = keys.indexOf(key)
    if (index < 0) return
    const step = e.shiftKey ? -1 : 1
    if (step > 0 ? at !== elements.length - 1 : at !== 0) return
    const slotOf = (k: string) => scroller.querySelector(`[data-vkey="${CSS.escape(k)}"]`)
    for (let i = index + step; i >= 0 && i < keys.length; i += step) {
      const next = keys[i]
      if (next === 'header:pinned') continue
      if (slotOf(next)) return
      e.preventDefault()
      ensure(next)
      queueMicrotask(() => {
        const target = focusables(slotOf(next))
        ;(step > 0 ? target[0] : target[target.length - 1])?.focus({ preventScroll: true })
      })
      return
    }
  }

  const NavBlock = (props: { blockKey: string }) => {
    const b = () => navLayout().blockMap.get(props.blockKey)!
    const keys = createMemo(() => {
      const block = b()
      const v = navView()
      const quick = shortcutIds()
      const tail = tailKey()
      return block.items
        .filter((it) => nearView(v, it.top, it.height) || (!!it.thread && quick.has(it.thread.id)) || it.key === tail)
        .map((it) => it.key)
    })
    const GroupHeader = () => {
      const g = createMemo(() => projectGroups().get(b().groupKey ?? '')!)
      const open = () => !foldedNow(g())
      const p = () => hubProject(g().name)
      const machine = () => (p() ? projectMachine(p()!) : undefined)
      const onProjectPage = () => {
        const r = route()
        return r.kind === 'project' && r.id === p()?.id
      }
      return (
        <BlockHeader
          title={g().name}
          icon={<ProjectIcon project={p()} size={18} class="mr-0.5" />}
          folded={!open()}
          activeCollapsed={onProjectPage() || (!open() && g().hasCurrent)}
          count={open() ? undefined : g().open.length}
          flag={open() ? undefined : g().flag}
          activeTitle={!open() ? g().currentTitle : undefined}
          onFold={searching() ? undefined : () => setFolded((f) => ({ ...f, [g().foldKey]: !f[g().foldKey] }))}
          newHref={href({ kind: 'new', project: g().name })}
          settingsHref={p() ? href({ kind: 'project', id: p()!.id }) : undefined}
          side={<Show when={machine()}>{(m) => <MachineTag m={m()} showStatus={m().name === g().name} />}</Show>}
        />
      )
    }
    return (
      <section data-ui="project-card" class={`${block} absolute inset-x-0`} style={{ top: `${b().top}px`, height: `${b().height}px` }}>
        <div data-vkey={b().headerKey}>
          <Switch>
            <Match when={b().kind === 'managers' && !b().items.length}>
              <NewManagerRow />
            </Match>
            <Match when={b().kind === 'managers'}>
              <BlockHeader title="Managers" newHref={href({ kind: 'new-manager' })} newLabel="New manager" showNew />
            </Match>
            <Match when={b().kind === 'pinned'}>
              <BlockHeader title="Pinned" side={<Pin size={13} class="text-faint" />} />
            </Match>
            <Match when={b().kind === 'group'}>
              <GroupHeader />
            </Match>
          </Switch>
        </div>
        <div class="relative" style={{ height: `${b().childrenHeight}px` }}>
          <For each={keys()}>{(key) => <ItemView itemKey={key} lookup={() => navLayout().itemMap} />}</For>
        </div>
      </section>
    )
  }

  const ItemView = (props: { itemKey: string; lookup: () => Map<string, FlatItem> }) => {
    const item = () => props.lookup().get(props.itemKey)!
    return (
      <div data-vkey={props.itemKey} class="absolute inset-x-0 top-0" style={{ top: `${item().offset}px` }}>
        <Switch fallback={<MoreView itemKey={props.itemKey} lookup={props.lookup} />}>
          <Match when={item().kind === 'row'}>
            <RowView itemKey={props.itemKey} lookup={props.lookup} />
          </Match>
          <Match when={item().kind === 'all'}>
            <button
              data-ui="button"
              type="button"
              class="flex h-8 w-full items-center pl-[66px] text-left text-[12.5px] font-medium text-sidebar-mute hover:text-sidebar-text max-md:h-11"
              onClick={() => showAll(item().thread!)}
            >
              {allWord(item().thread!, item().hidden ?? 0)}
            </button>
          </Match>
        </Switch>
      </div>
    )
  }

  const allWord = (t: Thread, listed: number) => {
    const all = startedBy(Object.values(state.threads), t.id).length
    return all > listed ? `All ${all} threads` : 'Open in Threads'
  }
  const showAll = (t: Thread) => {
    go({ kind: 'thread', id: t.id })
    setPanel({ kind: 'threads' })
  }

  const RowView = (props: { itemKey: string; lookup: () => Map<string, FlatItem> }) => {
    const item = () => props.lookup().get(props.itemKey)!
    const t = () => item().thread!
    const place = () => {
      const from = item().place
      return from === 'thread' ? threadPlace(t()) : from === 'folder' ? ownFolder(t()) : from === 'project' ? projectName(t()) : undefined
    }
    return (
      <div class="relative">
        <Row
          t={t()}
          active={current() === t().id}
          place={place()}
          showPlace={!item().quiet || item().place === 'thread'}
          num={num(t())}
          status={shown(t())}
          group={item().group}
          finished={!!item().finished}
          nested={!!item().nested}
          quiet={!!item().quiet}
          separator={!!item().separator}
          onUnfold={() => toggleGroup(t().id)}
        />
      </div>
    )
  }

  const MoreView = (props: { itemKey: string; lookup: () => Map<string, FlatItem> }) => {
    const item = () => props.lookup().get(props.itemKey)!
    return (
      <button
        data-ui="button"
        class="flex h-8 w-full items-center border-t border-sidebar-border/60 px-3 text-[12.5px] text-sidebar-mute hover:text-sidebar-text max-md:h-10"
        onClick={() => {
          const key = item().foldKey ?? ''
          setMore((m) => ({ ...m, [key]: !m[key] }))
        }}
      >
        {item().openMore ? 'Show fewer' : `Show ${item().hidden ?? 0} more`}
      </button>
    )
  }

  const SettledList = () => {
    let el: HTMLDivElement | undefined
    onCleanup(() => setSettledOpen(false))
    const { view, sync } = useView(() => el)
    createEffect(() => {
      settledLayout()
      queueMicrotask(sync)
    })
    const keys = createMemo(() => {
      const v = view()
      return settledLayout()
        .items.filter((it) => nearView(v, 10 + it.top, it.height))
        .map((it) => it.key)
    })
    const ensure = (key: string) => {
      const it = settledLayout().itemMap.get(key)
      if (it && el) showSpan(el, { key, top: 10 + it.top, size: it.height }, sync)
    }
    return (
      <div
        class="flex flex-1 flex-col justify-end overflow-hidden border-t border-sidebar-border"
        style={{ 'min-height': `min(11rem, ${(settled().length ? settledLayout().total : 32) + 21}px)` }}
      >
        <div
          ref={(node) => {
            el = node
          }}
          onScroll={sync}
          onKeyDown={(e) => handleTab(e, el!, settledLayout().order, ensure)}
          class="min-h-0 overflow-y-auto px-2.5 py-2.5"
        >
          <Show when={settled().length} fallback={<p class="px-2.5 py-1.5 text-[13px] text-faint">Nothing settled.</p>}>
            <div class={`${block} relative`} style={{ height: `${settledLayout().total}px` }}>
              <For each={keys()}>{(key) => <ItemView itemKey={key} lookup={() => settledLayout().itemMap} />}</For>
            </div>
          </Show>
        </div>
      </div>
    )
  }

  return (
    <aside
      data-ui="sidebar"
      class="flex h-full w-full flex-col"
      on:scroll={{ handleEvent: closeThreadHover, capture: true, passive: true }}
    >
      <ThreadHover />
      <div class="flex h-14 shrink-0 items-center gap-1 px-2.5">
        <a href={href({ kind: 'home' })} aria-label="Corra" class="flex h-9 items-center rounded-lg px-1.5">
          <img src="/favicon.svg" alt="" class="size-6" />
        </a>
        <UsageMeter />
        <a
          href={href({ kind: 'usage' })}
          aria-label="Usage stats"
          title="Usage stats"
          class={headBtn}
          classList={{ 'bg-ink/[0.07] text-sidebar-text': route().kind === 'usage' }}
          aria-current={route().kind === 'usage' ? 'page' : undefined}
        >
          <ChartColumn size={17} />
        </a>
        <div class="flex-1" />
        <a href={href({ kind: 'new-project' })} aria-label="New project" title="New project" class={headBtn}>
          <FolderPlus size={17} />
        </a>
        <a href={href({ kind: 'new' })} aria-label="New thread" title="New thread" class={headBtn}>
          <SquarePen size={17} />
        </a>
      </div>
      <div class="px-3 pb-2.5">
        <div class="flex h-9 items-center gap-2 rounded-lg bg-ink/[0.045] px-2.5 text-sidebar-mute focus-within:bg-ink/[0.075]">
          <Search size={14} />
          <input
            data-ui="input"
            aria-label="Find a thread"
            class="min-w-0 flex-1 bg-transparent text-[13.5px] text-sidebar-text placeholder:text-faint"
            placeholder="Find a thread"
            value={typed()}
            enterkeyhint="search"
            onInput={(e) => type(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.isComposing || !typed().trim()) return
              if (e.key === 'Escape') type('')
              else if (e.key === 'Enter') openPaletteWith(typed().trim())
              else return
              e.preventDefault()
            }}
          />
          <button
            data-ui="button"
            type="button"
            aria-label="Open quick switcher"
            title={`Quick switcher (${keyLabel('mod+k')})`}
            onClick={() => setPaletteOpen(true)}
            class="shrink-0 rounded-sm border border-sidebar-border/80 bg-raised/70 px-1.5 py-px font-mono text-[11px] text-faint hover:border-faint hover:text-sidebar-text max-md:hidden"
          >
            {keyLabel('mod+k')}
          </button>
        </div>
      </div>
      <nav
        ref={(node) => {
          navEl = node
        }}
        onScroll={syncNav}
        onKeyDown={(e) => handleTab(e, navEl!, navLayout().order, ensureNav)}
        class="relative min-h-0 overflow-y-auto px-2.5"
        classList={{ 'flex-1': !settledShown(), 'shrink grow-0': settledShown() }}
      >
        <Show when={navLayout().blocks.length > 0}>
          <div class="relative" style={{ height: `${navLayout().height}px` }}>
            <For each={visibleBlockKeys()}>{(blockKey) => <NavBlock blockKey={blockKey} />}</For>
          </div>
        </Show>
        <Show when={empty()}>
          <Show
            when={!q().trim() && noProjects()}
            fallback={
              <div class="pt-1 pb-4">
                <p class="px-2.5 py-6 text-[13.5px] leading-relaxed text-sidebar-mute">
                  {q().trim()
                    ? settled().length
                      ? 'Only settled threads match.'
                      : 'No matching threads.'
                    : 'No active threads yet. Start one and it shows up here.'}
                </p>
              </div>
            }
          >
            <div class="flex min-h-[calc(100%-4rem)] md:hidden">
              <NoProjects />
            </div>
            <div class="pt-1 pb-4 max-md:hidden">
              <p class="px-2.5 py-6 text-[13.5px] leading-relaxed text-sidebar-mute">
                No active threads yet. Start one and it shows up here.
              </p>
            </div>
          </Show>
        </Show>
        <Show when={q().trim()}>
          <button
            data-ui="button"
            type="button"
            class="mb-3 flex h-9 w-full items-center gap-2 rounded-lg px-2.5 text-left text-[13px] text-sidebar-mute hover:bg-ink/[0.06] hover:text-sidebar-text max-md:h-11"
            onClick={() => openPaletteWith(typed().trim())}
          >
            <MessageSquareText size={14} class="shrink-0" />
            <span class="min-w-0 flex-1 truncate">Search all messages</span>
            <kbd class="shrink-0 font-mono text-[11px] text-faint max-md:hidden">Enter</kbd>
          </button>
        </Show>
      </nav>
      <Show when={settledShown()}>
        <SettledList />
      </Show>
      <Show when={toOffer()}>
        <LazyPane what="the threads on your computer">
          <OutsideCard />
        </LazyPane>
      </Show>
      <HubRow />
      <div
        ref={atBottom}
        class="grid h-[52px] shrink-0 grid-cols-[minmax(auto,1fr)_minmax(0,auto)_minmax(auto,1fr)] items-center border-t border-sidebar-border px-2.5"
      >
        <div class="flex">
          <button
            data-ui="button"
            class={`${headBtn} max-md:hidden`}
            aria-label="Hide the sidebar"
            title={`Hide the sidebar (${keyLabel('mod+b')})`}
            onClick={() => toggleSidebar(true)}
          >
            <PanelLeftClose size={17} />
          </button>
        </div>
        <div class="flex min-w-0">
          <Show when={settled().length}>
            <button
              data-ui="button"
              class="relative tap flex h-8 min-w-0 items-center gap-1.5 rounded-lg px-2 text-[13px] text-sidebar-mute hover:bg-ink/[0.06] hover:text-sidebar-text"
              classList={{ 'bg-ink/[0.07] text-sidebar-text': settledShown() }}
              aria-expanded={settledShown()}
              onClick={() => setSettledOpen(!settledOpen())}
            >
              <span class="truncate">Settled</span> <span class="num shrink-0">{settled().length}</span>
              <ChevronUp size={13.5} class="shrink-0 transition-transform duration-100" classList={{ 'rotate-180': settledOpen() }} />
            </button>
          </Show>
        </div>
        <div class="flex items-center justify-end gap-1">
          <LazyPane what="updates">
            <UpdateButton />
          </LazyPane>
          <a
            href={href({ kind: 'settings' })}
            aria-label="Settings"
            title="Settings"
            class={headBtn}
            classList={{ 'bg-ink/[0.07] text-sidebar-text': route().kind === 'settings' }}
          >
            <Settings size={17} />
          </a>
        </div>
      </div>
    </aside>
  )
}

function NewManagerRow() {
  return (
    <a
      href={href({ kind: 'new-manager' })}
      class="flex h-9 items-center gap-2 px-3 text-[13px] text-sidebar-mute hover:bg-(--sidebar-row-hover) hover:text-sidebar-text max-md:h-11"
      aria-current={route().kind === 'new-manager' ? 'page' : undefined}
    >
      <Plus size={15} class="shrink-0" />
      New manager
    </a>
  )
}

const block = 'overflow-hidden rounded-xl border border-sidebar-border bg-raised'

const letGo = (e: MouseEvent & { currentTarget: HTMLElement }) => {
  if (e.detail) e.currentTarget.blur()
}

const hoverBtn =
  'flex size-[26px] shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/[0.06] hover:text-sidebar-text max-md:size-11'

function MachineTag(props: { m: Machine; showStatus?: boolean }) {
  const laptop = () => paired(props.m.provider)
  const look = () => machineLook(props.m)
  const tip = () => `${laptop() ? props.m.name : `${providerLabel(props.m.provider)} machine`}: ${look().word}`
  return (
    <span class={`flex min-w-[13px] items-center gap-1 overflow-hidden text-[11.5px] font-medium ${toneText[look().tone]}`} title={tip()}>
      <ProviderIcon provider={props.m.provider} mono size={13} class="shrink-0" />
      <span class="truncate">{laptop() && !props.showStatus ? props.m.name : look().word}</span>
    </span>
  )
}

function BlockHeader(props: {
  title: string
  icon?: JSX.Element
  side?: JSX.Element
  folded?: boolean
  activeCollapsed?: boolean
  count?: number
  activeTitle?: string
  onFold?: () => void
  newHref?: string
  settingsHref?: string
  newLabel?: string
  showNew?: boolean
  flag?: Shown
}) {
  const actions = () => !!props.settingsHref || !!props.newHref
  const buttons = () => (
    <>
      <Show when={props.settingsHref}>
        <a
          href={props.settingsHref}
          aria-label={`${props.title}'s settings`}
          title={`${props.title}'s settings`}
          class={hoverBtn}
          onClick={letGo}
        >
          <SlidersHorizontal size={13} />
        </a>
      </Show>
      <Show when={props.newHref}>
        <a
          href={props.newHref}
          aria-label={props.newLabel ?? `New thread in ${props.title}`}
          title={props.newLabel ?? `New thread in ${props.title}`}
          class={hoverBtn}
          onClick={letGo}
        >
          <Plus size={14} />
        </a>
      </Show>
    </>
  )
  const heading = () => (
    <>
      {props.icon}
      <span class="min-w-0 truncate text-[13px] font-semibold tracking-[-0.005em] text-sidebar-text">
        {props.title}
        <Show when={props.activeTitle}>
          <span class="font-normal text-sidebar-mute"> · {props.activeTitle}</span>
        </Show>
      </span>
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
    </>
  )
  return (
    <div
      class="group flex h-9 items-center gap-1.5 pr-1 pl-3 max-md:h-11"
      classList={{ 'border-b border-sidebar-border/60': !props.folded, 'bg-ink/[0.045]': !!props.activeCollapsed }}
    >
      <button
        data-ui="button"
        class="flex h-full min-w-0 flex-auto items-center gap-1.5 text-left"
        aria-expanded={props.onFold ? !props.folded : undefined}
        disabled={!props.onFold}
        onClick={() => props.onFold?.()}
      >
        {heading()}
      </button>
      <div class="grid min-w-14 shrink-[4] items-center justify-items-end *:col-start-1 *:row-start-1 max-md:min-w-[13px]">
        <Show when={props.side}>
          <div
            class="flex min-w-[13px] max-w-full md:pr-2"
            classList={{
              'md:group-hover:pointer-events-none md:group-hover:opacity-0 md:group-has-[:focus-visible]:pointer-events-none md:group-has-[:focus-visible]:opacity-0':
                actions(),
            }}
          >
            {props.side}
          </div>
        </Show>
        <Show when={actions()}>
          <div
            class="relative z-10 flex shrink-0 gap-1 max-md:hidden"
            classList={{ 'opacity-0 group-hover:opacity-100 group-has-[:focus-visible]:opacity-100': !props.showNew }}
          >
            {buttons()}
          </div>
        </Show>
      </div>
      <Show when={actions()}>
        <div class="flex shrink-0 md:hidden">{buttons()}</div>
      </Show>
    </div>
  )
}

const FLAG: Partial<Record<Shown, string>> = {
  waiting: 'A thread here needs you',
  error: 'A thread here failed',
  done: 'A thread here is done',
}

function Row(props: {
  t: Thread
  active: boolean
  place?: string
  showPlace: boolean
  num?: number
  status: Shown
  group?: Group
  finished: boolean
  nested?: boolean
  quiet: boolean
  separator?: boolean
  onUnfold: () => void
}) {
  const shown = () => props.status
  const strong = () => shown() === 'waiting' || shown() === 'done'
  const place = () => (props.showPlace ? props.place : undefined)
  const when = () => (
    <Show
      when={hints() && props.num}
      fallback={
        <span class="num block shrink-0 text-[12px]" classList={{ 'text-faint': !props.active, 'text-sidebar-mute': props.active }}>
          {ago(props.t.updated_at)}
        </span>
      }
    >
      <kbd
        class="num flex h-[18px] min-w-[18px] shrink-0 items-center justify-center rounded-sm border border-sidebar-border bg-raised px-1 font-mono text-[11px] text-sidebar-text shadow-[0_1px_0_var(--line)]"
        title={keyLabel(jumpNeedsShift() ? `ctrl+shift+${props.num}` : `ctrl+${props.num}`)}
      >
        <Show when={hints() === 'ctrl' && jumpNeedsShift()}>
          <ArrowBigUp size={11} class="mr-px text-sidebar-mute" aria-label="Shift" />
        </Show>
        {props.num}
      </kbd>
    </Show>
  )
  return (
    <>
      <a
        href={href({ kind: 'thread', id: props.t.id })}
        data-ui="thread-row"
        data-status={shown()}
        data-selected={props.active ? 'true' : undefined}
        {...contextMenu(() => threadActions(props.t, (m) => pushToast(m)))}
        {...threadHover(() => props.t.id)}
        aria-current={props.active ? 'page' : undefined}
        class="group/card flex min-w-0 items-center [-webkit-touch-callout:none] gap-2.5 py-2 transition-colors duration-100 max-md:py-3"
        classList={{
          'border-t border-transparent': props.separator !== false,
          'pl-2.5': !props.nested,
          'pr-3': !props.group,
          'pr-[50px] max-md:pr-[68px]': !!props.group,
          'relative pl-[34px] before:absolute before:inset-y-0 before:left-[22px] before:w-px before:bg-sidebar-border': !!props.nested,
        }}
      >
        <ThreadMark t={props.t} status={shown()} size={props.nested ? 22 : 26} class="-my-1" />
        <span class="sr-only">{harnessOf(props.t.agent).name}</span>
        <span class="flex min-w-0 flex-1 flex-col gap-0.5">
          <span class="flex items-center gap-2">
            <span
              class="min-w-0 flex-1 truncate text-[14px] leading-5 transition-colors duration-100"
              classList={{
                'text-faint group-hover/card:text-sidebar-mute': !!props.t.settled_at && !props.nested && !props.active,
                'font-medium text-sidebar-text': strong() || props.active,
                'text-sidebar-text/80 group-hover/card:text-sidebar-text':
                  (!props.t.settled_at || !!props.nested) && !strong() && !props.active,
              }}
            >
              {props.t.title}
            </span>
            <Show when={props.quiet && place()}>{(p) => <span class="max-w-20 truncate text-[12px] text-faint">{p()}</span>}</Show>
            <Show when={!props.group}>{when()}</Show>
          </span>
          <Show when={!props.quiet && (!props.group || props.group.owns)}>
            <span class="flex h-[18px] items-center gap-1.5 text-[12px] text-sidebar-mute">
              <Show when={!props.finished} fallback="Finished">
                <Doing
                  thread={props.t}
                  status={shown()}
                  context={{ waited: shown() === 'background' ? waitingWord(props.t) : undefined }}
                />
              </Show>
              <Show when={place()}>{(p) => <span class="ml-auto max-w-24 shrink-0 truncate pl-1 text-faint">{p()}</span>}</Show>
            </span>
          </Show>
          <Show when={props.group}>
            {(g) => (
              <span class="num flex h-[18px] items-center text-[12px] text-sidebar-mute">
                <DoingLine kind="agent" live={g().live} text={g().line} />
              </span>
            )}
          </Show>
        </span>
      </a>
      <Show when={props.group}>
        {(g) => (
          <button
            data-ui="button"
            type="button"
            class="group/open absolute inset-y-0 right-0 flex w-11 flex-col items-end gap-0.5 pt-[9px] pr-3 text-sidebar-mute -outline-offset-2 hover:text-sidebar-text max-md:w-14 max-md:pt-[13px]"
            aria-expanded={g().open}
            aria-label={`${g().line}, started by ${props.t.title}`}
            onClick={() => props.onUnfold()}
          >
            <span class="flex h-5 items-center">{when()}</span>
            <span class="-mr-[3px] flex size-[18px] items-center justify-center rounded-full transition-colors duration-100 group-hover/open:bg-ink/10">
              <ChevronDown
                size={14}
                class="transition-transform duration-150 motion-reduce:transition-none"
                classList={{ 'rotate-180': g().open }}
              />
            </span>
          </button>
        )}
      </Show>
    </>
  )
}
