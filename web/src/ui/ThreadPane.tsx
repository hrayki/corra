import { For, Show, createEffect, createMemo, createSignal, lazy, on, onCleanup, onMount } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import PanelRight from 'lucide-solid/icons/panel-right'
import Ellipsis from 'lucide-solid/icons/ellipsis'
import ExternalLink from 'lucide-solid/icons/external-link'
import GitBranch from 'lucide-solid/icons/git-branch'
import GitPullRequest from 'lucide-solid/icons/git-pull-request'
import ArrowDown from 'lucide-solid/icons/arrow-down'
import { closeThread, loadEarlier, openThread } from '../lib/feed'
import { liveStatus, state, synced } from '../lib/state'
import { lazyPart } from '../lib/version'
import { desktop } from '../lib/bridge'
import { waitingWord } from '../lib/now'
import { lastTab, panel, setPanel, windowWidth } from '../lib/panel'
import { poppedOut, sidebarCollapsed } from '../lib/layout'
import { isAwake, machineLook, machineState, threadMachine, threadPlace } from '../lib/machines'
import { clock, dayKey, dayLabel, tokens } from '../lib/format'
import { Composer } from './Composer'
import { EntryView, TurnBlock } from './Timeline'
import type { InputPart } from '../proto/InputPart'
import { isCompactCommand, openRequest, type TurnView } from '../lib/timeline'
import { askedFor } from './Requests'
import { IconBtn, LazyPane } from './controls'
import { Menu, type MenuItem } from './menus'
import { ProviderIcon } from './icons'
import { StatusMark } from './status'
import { Thumbs } from './pictures'
import { RunningTasks } from './Agents'
import { threadActions } from './actions'
import { prOf, primaryBranch, refreshChanges, totals as changeTotals } from '../lib/changes'
import { limitedNow } from '../lib/usage'
import { paired } from '../lib/catalog'
import { FindBar, createFind } from './Find'
import { ThreadUsage } from './ThreadUsage'
import { statusTone, statusWord, toneText } from '../lib/status'
import { href } from '../lib/route'
import { keyLabel } from '../lib/keymap'
import { prefs, type ThreadPlace } from '../lib/prefs'

const SidePanel = lazy(lazyPart(() => import('./Panel').then((m) => ({ default: m.SidePanel }))))

function rememberPlace(thread: string, place: ThreadPlace) {
  const all = { ...prefs.threadPlaces.get() }
  delete all[thread]
  all[thread] = place
  for (const k of Object.keys(all).slice(0, -50)) delete all[k]
  prefs.threadPlaces.set(all)
}

function repeatsError(turns: TurnView[], i: number) {
  const t = turns[i]
  const before = turns[i - 1]
  if (!before || !t.error || t.error !== before.error || t.input.length) return false
  return t.entries.every((e) => (e.type === 'notice' && e.text === t.error) || (e.type === 'item' && !!e.item.parent))
}

function Sending(props: { parts: InputPart[] }) {
  return (
    <div class="flex flex-col items-end gap-1 pb-4">
      <Thumbs parts={props.parts} class="mb-1 opacity-60" />
      <Show when={props.parts.some((x) => x.type === 'text')}>
        <div
          data-ui="user-message"
          class="max-w-[85%] rounded-2xl rounded-br-md px-4 py-2.5 text-[14px] leading-relaxed wrap-anywhere whitespace-pre-wrap opacity-60"
        >
          <For each={props.parts}>{(x) => x.type === 'text' && <span>{x.text}</span>}</For>
        </div>
      </Show>
      <div class="text-[12px] text-faint">Sending</div>
    </div>
  )
}

export function ThreadPane(props: { id: string }) {
  openThread(props.id)
  onMount(() => {
    void SidePanel.preload().catch((e) => console.warn('could not load the side panel early', e))
  })
  onCleanup(() => closeThread(props.id))
  const thread = () => state.threads[props.id]
  const view = () => state.views[props.id]
  const compacting = () => {
    const t = view()?.turns.at(-1)
    if (!t || t.outcome) return false
    const last = t.entries.at(-1)
    return last?.type === 'item' && last.item.body.type === 'compaction' ? !last.item.done : isCompactCommand(t.input) && !t.entries.length
  }
  const project = () => (thread() ? state.projects[thread()!.project] : undefined)
  const machine = () => threadMachine(props.id)
  const removed = () => {
    const m = machine()
    return !!m && paired(m.provider) && (machineState(m) === 'removing' || machineState(m) === 'removed')
  }
  const awake = () => {
    const m = machine()
    return !!m && machineLook(m).tone === 'ok'
  }
  const word = () => {
    const t = thread()
    if (!t) return ''
    const w = statusWord(liveStatus(t), {
      limited: limitedNow(state.usage[t.agent]),
      compacting: compacting(),
      waited: liveStatus(t) === 'background' ? waitingWord(t) : undefined,
    })
    const m = machine()
    return m && !paired(m.provider) && machineLook(m).word === w ? '' : w
  }
  const cwd = () => {
    const c = thread()?.cwd ?? ''
    const home = machine()?.info?.home
    return home && c.startsWith('~/') ? home + c.slice(1) : c
  }

  let scroller!: HTMLDivElement
  const [stick, setStick] = createSignal(true)
  let byHand = 0
  let pending: { anchor: string; offset: number } | null = null
  let restoreFrame = 0
  let lastTop = 0
  let saveTimer: number | undefined
  let latest: { id: string; place: ThreadPlace } | null = null
  const touched = () => (byHand = Date.now())
  const fromBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight
  const toBottom = () => {
    if (!scroller || !stick()) return
    scroller.scrollTop = scroller.scrollHeight
    lastTop = scroller.scrollTop
    requestAnimationFrame(() => {
      if (!scroller || !stick()) return
      scroller.scrollTop = scroller.scrollHeight
      lastTop = scroller.scrollTop
    })
  }
  const asking = createMemo(() => openRequest(view()))
  const [askSeen, setAskSeen] = createSignal(true)
  const askCard = () => {
    const id = asking()?.id
    return id && scroller ? scroller.querySelector<HTMLElement>(`[data-request="${CSS.escape(id)}"]`) : null
  }
  const checkAsk = () => {
    const card = askCard()
    if (!card) return setAskSeen(true)
    const r = card.getBoundingClientRect()
    const s = scroller.getBoundingClientRect()
    setAskSeen(r.bottom > s.top + 32 && r.top < s.bottom - 32)
  }
  const showAsk = () => {
    const card = askCard()
    if (!card) return
    setStick(false)
    const r = card.getBoundingClientRect()
    const top = scroller.getBoundingClientRect().top
    const room = scroller.clientHeight - 64
    scroller.scrollTop += r.height + 16 <= room ? r.bottom - top - room : r.top - top - 16
    setStick(fromBottom() < 8)
    checkAsk()
  }
  let landed = ''
  createEffect(
    on(
      () => [props.id, !!view(), asking()?.id] as const,
      ([id, has, ask]) => {
        if (!has || landed === id) return
        landed = id
        if (ask) requestAnimationFrame(() => requestAnimationFrame(showAsk))
      },
    ),
  )
  createEffect(on(asking, () => requestAnimationFrame(checkAsk)))
  const waiting = () => {
    const ask = asking()
    if (!ask) return undefined
    return { text: `Waiting for ${askedFor(ask)}.`, onShow: askSeen() ? undefined : showAsk }
  }
  const pin = (content: HTMLDivElement) => {
    const ro = new ResizeObserver(() => {
      if (scroller && !pending && fromBottom() < 1) setStick(true)
      if (scroller && stick()) {
        scroller.scrollTop = scroller.scrollHeight
        lastTop = scroller.scrollTop
      }
      checkAsk()
    })
    queueMicrotask(() => {
      ro.observe(content)
      if (scroller) ro.observe(scroller)
    })
    onCleanup(() => ro.disconnect())
  }
  const [fetching, setFetching] = createSignal(false)
  const earlier = () => (state.earlier[props.id] ?? null) !== null
  const nearTop = () => !!scroller && !pending && !stick() && scroller.scrollTop < 800
  const more = async () => {
    if (!earlier() || fetching()) return
    setFetching(true)
    const below = scroller.scrollHeight - scroller.scrollTop
    try {
      await loadEarlier(props.id)
    } finally {
      requestAnimationFrame(() => {
        setFetching(false)
        if (!scroller) return
        if (!stick()) scroller.scrollTop = scroller.scrollHeight - below
        if (nearTop()) void more()
      })
    }
  }
  const flush = () => {
    clearTimeout(saveTimer)
    saveTimer = undefined
    if (latest) rememberPlace(latest.id, latest.place)
    latest = null
  }
  const remember = () => {
    if (pending || !scroller) return
    let place: ThreadPlace | undefined
    if (fromBottom() < 8) place = { bottom: true }
    else {
      const top = scroller.getBoundingClientRect().top
      const below = (e: HTMLElement) => e.getBoundingClientRect().bottom > top && e.offsetHeight > 0
      const turn = [...scroller.querySelectorAll<HTMLElement>('[data-turn]')].find(below)
      const el = (turn && [...turn.querySelectorAll<HTMLElement>('[data-find]')].find(below)) ?? turn
      const anchor = el?.dataset.find ?? el?.dataset.turn
      if (el && anchor) place = { anchor, offset: el.getBoundingClientRect().top - top }
    }
    if (!place) return
    latest = { id: props.id, place }
    saveTimer ??= window.setTimeout(flush, 200)
  }
  const scheduleRestore = () => {
    cancelAnimationFrame(restoreFrame)
    if (!pending || !scroller || !view()) return
    const { anchor, offset } = pending
    let tries = 0
    let steady = 0
    const step = () => {
      const key = CSS.escape(anchor)
      const el = scroller.querySelector<HTMLElement>(`[data-find="${key}"], [data-turn="${key}"]`)
      tries++
      if (!el) {
        if (tries < 3) {
          restoreFrame = requestAnimationFrame(step)
          return
        }
        scroller.scrollTop = 0
        pending = null
        checkAsk()
        return
      }
      const delta = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top - offset
      if (Math.abs(delta) > 0.5) {
        scroller.scrollTop += delta
        steady = 0
      } else steady++
      if (steady < 2 && tries < 12) {
        restoreFrame = requestAnimationFrame(step)
        return
      }
      pending = null
      lastTop = scroller.scrollTop
      checkAsk()
    }
    step()
  }
  const onScroll = () => {
    if (pending) return
    const top = scroller.scrollTop
    const hand = Date.now() - byHand < 400
    const near = fromBottom() < 8
    if (top < lastTop) setStick(!hand && fromBottom() < 1)
    else if (top > lastTop && near) setStick(true)
    else if (hand && !near) setStick(false)
    lastTop = top
    remember()
    if (nearTop()) void more()
    checkAsk()
  }
  createEffect(
    on(
      () => [props.id, earlier(), view()?.turns.length] as const,
      () => requestAnimationFrame(() => nearTop() && void more()),
    ),
  )
  let shown = ''
  createEffect(
    on(
      () => [props.id, view()?.lastSeq ?? -1, view()?.turns.length ?? -1] as const,
      ([id]) => {
        if (shown !== id) {
          flush()
          shown = id
          cancelAnimationFrame(restoreFrame)
          pending = null
          lastTop = scroller?.scrollTop ?? 0
          const saved = prefs.threadPlaces.get()[id]
          if (saved && !('bottom' in saved)) {
            setStick(false)
            pending = saved
          } else {
            setStick(true)
            requestAnimationFrame(toBottom)
          }
        }
        if (pending) scheduleRestore()
      },
    ),
  )
  const flushHidden = () => document.visibilityState === 'hidden' && flush()
  window.addEventListener('pagehide', flush)
  document.addEventListener('visibilitychange', flushHidden)
  onCleanup(() => {
    window.removeEventListener('pagehide', flush)
    document.removeEventListener('visibilitychange', flushHidden)
    cancelAnimationFrame(restoreFrame)
    if (scroller?.isConnected) remember()
    flush()
  })
  const contentKey = createMemo(() => {
    const v = view()
    if (!v) return 0
    const t = v.turns.at(-1)
    const e = t?.entries.at(-1)
    const live = e?.type === 'item' ? (e.item.live?.length ?? 0) + (e.item.liveInput?.length ?? 0) : 0
    return v.lastSeq * 1e6 + (t?.entries.length ?? 0) * 1e3 + live + (state.pending[props.id]?.length ?? 0)
  })
  createEffect(
    on(contentKey, () => {
      if (stick()) requestAnimationFrame(toBottom)
      requestAnimationFrame(checkAsk)
    }),
  )

  const context = () => {
    const c = state.live[props.id]?.context
    if (!c?.used_tokens) return undefined
    return `${tokens(c.used_tokens)} tokens`
  }
  const contextHint = () => {
    const c = state.live[props.id]?.context
    if (!c?.used_tokens) return undefined
    return c.window_tokens
      ? `${c.used_tokens.toLocaleString()} of ${c.window_tokens.toLocaleString()} tokens of context (${Math.round((c.used_tokens / c.window_tokens) * 100)}%)`
      : `${c.used_tokens.toLocaleString()} tokens of context`
  }
  const totals = () => {
    const t = changeTotals(props.id)
    return { n: t.files, a: t.added, r: t.removed }
  }
  const branchInfo = () => primaryBranch(props.id)
  const pr = () => prOf(props.id)
  const prSummary = () => {
    const p = pr()
    if (!p) return null
    const c = p.checks
    let tone: 'ok' | 'bad' | 'warn' | 'mute' = 'mute'
    let checksNote = p.draft ? 'Draft' : 'Open'
    if (c && c.total > 0) {
      if (c.failing > 0) {
        tone = 'bad'
        checksNote = `${c.failing} failing`
      } else if (c.pending > 0) {
        tone = 'warn'
        checksNote = `${c.pending} running`
      } else {
        tone = 'ok'
        checksNote = `${c.total}/${c.total} passed`
      }
    }
    return { pr: p, tone, title: `PR #${p.number}: ${p.title} (${checksNote})` }
  }

  createEffect(
    on(
      () => {
        const v = view()
        const connected = state.conn === 'open'
        if (!connected || !awake() || !v) return null
        return [props.id, v.turns.filter((t) => t.outcome).length] as const
      },
      (req) => {
        if (req) void refreshChanges(req[0])
      },
    ),
  )

  const [error, setError] = createSignal('')
  const find = createFind({ thread: props.id, scroller: () => scroller, unstick: () => setStick(false) })
  const menu = createMemo<MenuItem[]>(() =>
    thread()
      ? [{ label: 'Find in thread', hint: keyLabel('mod+f'), onSelect: find.show }, 'sep', ...threadActions(thread()!, setError)]
      : [],
  )
  const showActions = () => poppedOut() || sidebarCollapsed() || windowWidth() < 768

  const [background, setBackground] = createSignal(false)
  createEffect(() => {
    const at = state.live[props.id]?.background ?? 0
    const left = at > 0 ? 45_000 - (Date.now() - at) : 0
    if (left <= 0) {
      setBackground(false)
      return
    }
    setBackground(true)
    const id = window.setTimeout(() => setBackground(false), left)
    onCleanup(() => clearTimeout(id))
  })

  return (
    <Show when={thread()} fallback={<Missing id={props.id} />}>
      <div class="relative flex min-h-0 flex-1">
        <div data-ui="chat" class="flex min-w-0 flex-1 flex-col" classList={{ 'max-md:hidden': !!panel() }}>
          <header data-ui="header" class="flex h-[52px] shrink-0 items-center gap-2 border-b px-3 sm:px-5">
            <a
              href={href({ kind: 'home' })}
              aria-label="Back to threads"
              class="-ml-1 flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
            >
              <ArrowLeft size={18} />
            </a>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-2">
                <StatusMark status={liveStatus(thread()!)} />
                <h1 class="truncate text-[14px] font-semibold">{thread()!.title}</h1>
              </div>
              <div class="flex items-center gap-1.5 overflow-hidden pl-[22px] text-[12px] whitespace-nowrap text-mute [&>*]:shrink-0">
                <span class="min-w-0 shrink! truncate" title={thread()!.cwd}>
                  {threadPlace(thread()!)}
                </span>
                <Show when={!awake()}>
                  <Show
                    when={machine()}
                    fallback={
                      <>
                        <span class="text-faint">·</span>
                        <span class="inline-flex items-center gap-1">
                          <ProviderIcon provider={project()?.provider ?? ''} mono size={12} />
                          No machine yet
                        </span>
                      </>
                    }
                  >
                    {(m) => (
                      <>
                        <span class="text-faint">·</span>
                        <span
                          class={`inline-flex items-center gap-1 ${toneText[machineLook(m()).tone]}`}
                          title={
                            removed()
                              ? `${m().name} was removed from Corra`
                              : m().ephemeral && m().expires_at
                                ? `${m().name} · temporary machine until ${clock(m().expires_at!)}`
                                : m().name
                          }
                        >
                          <ProviderIcon provider={m().provider} mono size={12} />
                          {paired(m().provider) ? m().name : machineLook(m()).word}
                          <Show when={m().ephemeral}>
                            <span class="rounded-sm bg-ink/[0.07] px-1 text-[10.5px] font-medium text-mute">temp</span>
                          </Show>
                          <Show when={removed()}>
                            <span class="rounded-sm bg-ink/[0.07] px-1 text-[10.5px] font-medium text-mute">
                              {machineLook(m()).word.toLowerCase()}
                            </span>
                          </Show>
                        </span>
                      </>
                    )}
                  </Show>
                </Show>
                <Show when={branchInfo()}>
                  {(b) => (
                    <>
                      <span class="text-faint max-lg:hidden">·</span>
                      <span
                        class="inline-flex max-w-36 items-center gap-1 truncate font-mono text-[11.5px] text-ink/75 max-lg:hidden"
                        title={`Branch ${b().branch}`}
                      >
                        <GitBranch size={11} class="shrink-0 text-faint" />
                        <span class="truncate">{b().branch}</span>
                      </span>
                    </>
                  )}
                </Show>
                <Show when={prSummary()}>
                  {(p) => (
                    <a
                      href={p().pr.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      title={p().title}
                      class="inline-flex shrink-0 items-center gap-1 rounded-md border border-line bg-raised px-1.5 py-px font-mono text-[11px] hover:border-faint max-md:hidden"
                    >
                      <GitPullRequest size={11} class="text-mute" />
                      <span>#{p().pr.number}</span>
                      <span
                        class="size-1.5 rounded-full"
                        classList={{
                          'bg-ok': p().tone === 'ok',
                          'bg-bad': p().tone === 'bad',
                          'bg-warn pulse': p().tone === 'warn',
                          'bg-faint': p().tone === 'mute',
                        }}
                      />
                    </a>
                  )}
                </Show>
                <Show when={word()}>
                  <span class="text-faint">·</span>
                  <span class={statusTone[liveStatus(thread()!)]}>{word()}</span>
                </Show>
                <Show when={context()}>
                  <span class="text-faint max-sm:hidden">·</span>
                  <span class="num max-sm:hidden" title={contextHint()}>
                    {context()}
                  </span>
                </Show>
                <ThreadUsage thread={props.id} />
              </div>
            </div>
            <Show when={poppedOut() ? null : desktop()}>
              {(d) => (
                <IconBtn
                  label="Open thread in a new window"
                  class="max-md:hidden"
                  onClick={() => void d().windows.popOutThread(thread()!.id)}
                >
                  <ExternalLink size={15} />
                </IconBtn>
              )}
            </Show>
            <button
              data-ui="button"
              class="flex h-8 items-center gap-1.5 rounded-lg px-2 text-mute hover:bg-ink/5 hover:text-ink max-md:h-10"
              classList={{ 'bg-ink/5 text-ink': !!panel() }}
              aria-label="Changes, files and terminal"
              aria-expanded={!!panel()}
              title="Changes, files and terminal"
              onClick={() => setPanel(panel() ? null : lastTab())}
            >
              <Show when={totals().n > 0}>
                <span class="num font-mono text-[11.5px] text-ok">+{totals().a}</span>
                <span class="num font-mono text-[11.5px] text-bad">−{totals().r}</span>
              </Show>
              <PanelRight size={16} />
            </button>
            <Show when={showActions()}>
              <Menu
                label="Thread actions"
                align="end"
                items={menu()}
                class="inline-flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
              >
                <Ellipsis size={16} />
              </Menu>
            </Show>
          </header>
          <Show when={find.open()}>
            <FindBar find={find} />
          </Show>
          <Show when={error()}>
            <button
              data-ui="button"
              class="border-b border-line bg-bad/5 px-5 py-1.5 text-left text-[12.5px] text-bad"
              onClick={() => setError('')}
            >
              {error()}
            </button>
          </Show>
          <Show when={state.projectStatus[thread()!.project]?.setup?.ok === false}>
            <a
              href={href({ kind: 'project', id: thread()!.project })}
              class="flex items-center justify-between border-b border-line bg-warn/10 px-5 py-1.5 text-[12.5px] text-warn hover:bg-warn/15"
            >
              <span>Project setup failed — some tools or repos may be missing.</span>
              <span class="font-medium underline underline-offset-2">View setup log</span>
            </a>
          </Show>
          <div data-ui="timeline" class="relative min-h-0 flex-1">
            <div data-ui="chat-wallpaper" aria-hidden="true" />
            <div
              ref={scroller}
              onScroll={onScroll}
              onWheel={touched}
              onTouchMove={touched}
              onPointerDown={touched}
              onKeyDown={touched}
              class="h-full overflow-y-auto"
            >
              <div ref={pin} class="mx-auto max-w-3xl px-4 pt-7 pb-2 sm:px-6">
                <Show when={earlier()}>
                  <div class="pb-7 text-center">
                    <button
                      data-ui="button"
                      class="text-[12.5px] text-mute hover:text-ink disabled:pointer-events-none"
                      disabled={fetching()}
                      onClick={() => void more()}
                    >
                      {fetching() ? 'Loading earlier turns…' : 'Show earlier turns'}
                    </button>
                  </div>
                </Show>
                <Show when={!view() && state.loading[props.id]}>
                  <div class="space-y-6 py-4" aria-label="Loading thread">
                    <div class="flex justify-end">
                      <div class="h-10 w-56 rounded-2xl rounded-br-md bg-panel pulse" />
                    </div>
                    <div class="space-y-2.5">
                      <div class="h-3.5 w-32 rounded-sm bg-ink/[0.06] pulse" />
                      <div class="h-4 w-5/6 rounded-sm bg-ink/[0.05] pulse" />
                      <div class="h-4 w-2/3 rounded-sm bg-ink/[0.05] pulse" />
                    </div>
                  </div>
                </Show>
                <For each={view()?.preface ?? []}>
                  {(e) => (
                    <div class="pb-4">
                      <EntryView thread={props.id} entry={e} />
                    </div>
                  )}
                </For>
                <For each={view()?.turns ?? []}>
                  {(t, i) => {
                    const showDay = () => {
                      if (!t.started) return false
                      const turns = view()?.turns ?? []
                      if (i() === 0) return true
                      const prev = turns[i() - 1]
                      return !prev?.started || dayKey(prev.started) !== dayKey(t.started)
                    }
                    return (
                      <>
                        <Show when={showDay()}>
                          <div class="mb-5 flex items-center gap-3 text-[11.5px] font-medium text-faint">
                            <span class="h-px flex-1 bg-line/70" />
                            <span>{dayLabel(t.started)}</span>
                            <span class="h-px flex-1 bg-line/70" />
                          </div>
                        </Show>
                        <Show when={!repeatsError(view()!.turns, i())}>
                          <TurnBlock thread={props.id} turn={t} last={i() === (view()?.turns.length ?? 0) - 1} cwd={cwd()} />
                        </Show>
                        <For each={t.after}>
                          {(e) => (
                            <div class="pb-4">
                              <EntryView thread={props.id} entry={e} />
                            </div>
                          )}
                        </For>
                      </>
                    )
                  }}
                </For>
                <For each={(state.pending[props.id] ?? []).filter((p) => !p.queued)}>{(p) => <Sending parts={p.parts} />}</For>
                <Show when={thread()!.status === 'starting'}>
                  <div class="flex items-center gap-2 pb-4 text-[13px] text-mute">
                    <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                    {state.projectStatus[thread()!.project]?.stage ??
                      (machine() && isAwake(machine()!) ? 'Starting the agent' : machine() ? 'Waking the machine' : 'Starting a machine')}
                  </div>
                </Show>
                <Show
                  when={state.live[props.id]?.agents !== undefined}
                  fallback={
                    <Show when={background()}>
                      <div class="flex items-center gap-2 pb-4 text-[13px] text-mute">
                        <span class="size-2 rounded-full bg-faint pulse" />A background agent is still working
                      </div>
                    </Show>
                  }
                >
                  <RunningTasks thread={props.id} cwd={cwd()} />
                </Show>
              </div>
            </div>
          </div>
          <Show when={!stick() && !(asking() && askSeen())}>
            <div class="pointer-events-none relative h-0">
              <button
                data-ui="button"
                class="pointer-events-auto absolute -top-11 left-1/2 flex h-8 -translate-x-1/2 items-center gap-1.5 rounded-full border border-line bg-raised px-3 text-[12.5px] text-mute shadow-[var(--shadow)] hover:text-ink"
                onClick={() => {
                  setStick(true)
                  toBottom()
                }}
              >
                <ArrowDown size={13} />
                Jump to latest
              </button>
            </div>
          </Show>
          <Composer thread={thread()!} waiting={waiting()} />
        </div>
        <Show when={panel()}>
          <LazyPane
            what="the side panel"
            onClose={() => setPanel(null)}
            class="w-80 shrink-0 border-l border-line bg-bg max-md:fixed max-md:inset-0 max-md:z-30 max-md:w-full"
          >
            <SidePanel thread={props.id} />
          </LazyPane>
        </Show>
      </div>
    </Show>
  )
}

function Missing(props: { id: string }) {
  return (
    <div class="flex flex-1 items-center justify-center p-8 text-[13px] text-mute">
      <Show when={synced()} fallback={state.hubFailed ? '' : 'Loading'}>
        <div class="text-center">
          <div>This thread isn't here.</div>
          <a class="mt-2 inline-block text-ink underline decoration-line underline-offset-4" href={href({ kind: 'home' })}>
            Start a new one
          </a>
          <span class="hidden">{props.id}</span>
        </div>
      </Show>
    </div>
  )
}
