import { For, Show, createComputed, createEffect, createMemo, createSignal, lazy, on, onCleanup, onMount, untrack } from 'solid-js'
import ArrowDown from 'lucide-solid/icons/arrow-down'
import { closeThread, loadEarlier, openAgain, openThread } from '../lib/feed'
import { liveStatus, state, synced } from '../lib/state'
import { opens } from '../lib/arrived'
import { lazyPart } from '../lib/version'
import { panel, panelCovers, panelForAnotherThread, setPanel } from '../lib/panel'
import { backCloses } from '../lib/nav'
import { threadCwd, threadFacts } from '../lib/threadFacts'
import { setMoving } from '../lib/dialogs'
import { isAwake, nowhereToRun } from '../lib/machines'
import { dayKey, dayLabel } from '../lib/format'
import { Composer } from './Composer'
import { EntryView, TurnBlock } from './Timeline'
import type { Pending } from '../lib/model'
import { accessAsk, openRequest, unanswered, type TurnView } from '../lib/timeline'
import { holds } from '../lib/find'
import { RequestsOutOfView, askedFor } from './Requests'
import { cardsOutOfView } from '../lib/access'
import { canMove } from './actions'
import { Btn, LazyPane } from './controls'
import { Gutter } from './Gutter'
import { PhoneHeader, ThreadCorners, clearsCorners } from './ThreadHeader'
import { RunningTasks } from './Agents'
import { recallChanges, refreshChanges } from '../lib/changes'
import { FindBar, createFind, findTarget } from './Find'
import { createResting, drawnAtFirst, heldPlace } from './resting'
import { passage } from '../lib/search'
import { poppedOut } from '../lib/layout'
import { atBottom } from '../lib/bottom'
import { href } from '../lib/route'
import { NONE, WHOLE, heldBack, oneMore, type Held } from '../lib/fill'
import { prefs, type ThreadPlace } from '../lib/prefs'

const SCROLLS_ON_MS = 5000
const MOST_EVENTS = 2400

const SidePanel = lazy(lazyPart(() => import('./Panel').then((m) => ({ default: m.SidePanel }))))
const InTrash = lazy(lazyPart(() => import('./InTrash').then((m) => ({ default: m.InTrash }))))
const SetupFailed = lazy(lazyPart(() => import('./SetupFailed').then((m) => ({ default: m.SetupFailed }))))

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
  if (!t || !before || !t.error || t.error !== before.error || t.input.length) return false
  return t.entries.every((e) => (e.type === 'notice' && e.text === t.error) || (e.type === 'item' && !!e.item.parent))
}

const whenIdle = (f: () => void) => {
  if (typeof requestIdleCallback === 'function') {
    const id = requestIdleCallback(f, { timeout: 200 })
    return () => cancelIdleCallback(id)
  }
  const id = setTimeout(f, 30)
  return () => clearTimeout(id)
}

const asTurn = (p: Pending): TurnView => ({ id: p.client, input: p.parts, settings: {}, started: p.at, entries: [], after: [] })

export function ThreadPane(props: { id: string }) {
  openThread(props.id)
  onMount(() => {
    void SidePanel.preload().catch((e) => console.warn('could not load the side panel early', e))
    void InTrash.preload().catch((e) => console.warn('could not load the trash line early', e))
  })
  onCleanup(() => {
    closeThread(props.id)
    panelForAnotherThread()
  })
  const thread = () => state.threads[props.id]
  backCloses(
    () => panel() && panelCovers() && thread(),
    () => setPanel(null),
  )
  const view = () => state.views[props.id]
  const facts = threadFacts(props.id)
  const machine = facts.machine
  const cwd = () => threadCwd(props.id)

  const leftAt = () => {
    const saved = prefs.threadPlaces.get()[props.id]
    return saved && 'anchor' in saved ? saved.anchor : undefined
  }
  const atFirst = createMemo<Held | undefined>((was) => {
    const v = view()
    return (
      was ??
      (v?.turns.length
        ? untrack(() =>
            leftAt() === undefined && !openRequest(v) && passage()?.thread !== props.id
              ? heldBack(drawnAtFirst(v.turns), innerHeight * 1.5)
              : NONE,
          )
        : undefined)
    )
  })
  const [built, setBuilt] = createSignal<Held>()
  const [allShown, setAllShown] = createSignal(false)
  const veiled = () => (allShown() ? NONE : (atFirst() ?? NONE))
  const unbuilt = () => (allShown() ? NONE : (built() ?? atFirst() ?? NONE))
  const showAll = () => veiled().size > 0 && setAllShown(true)
  createEffect(() => {
    if (!veiled().size) return
    const left = unbuilt()
    if (!left.size) {
      const frame = requestAnimationFrame(() => setAllShown(true))
      onCleanup(() => cancelAnimationFrame(frame))
      return
    }
    let stop = () => {}
    const build = () => setBuilt(oneMore(left, untrack(() => view()?.turns) ?? []))
    const frame = requestAnimationFrame(() => (stop = whenIdle(build)))
    onCleanup(() => {
      cancelAnimationFrame(frame)
      stop()
    })
  })

  const turnsById = createMemo(() => new Map((view()?.turns ?? []).map((t) => [t.id, t])))
  const sending = createMemo(() => (state.pending[props.id] ?? []).filter((p) => !p.queued))
  const starts = createMemo(() => {
    const last = view()?.turns.at(-1)
    const first = sending()[0]
    return last && !last.outcome && last.id !== first?.client ? undefined : first
  })
  const rows = createMemo(() => {
    const first = starts()
    return [...new Set(first ? [...turnsById().keys(), first.client] : turnsById().keys())]
  })
  const doing = () => {
    if (thread()?.status !== 'starting') return starts() && !turnsById().has(starts()!.client) ? 'Sending' : 'Working'
    const stage = state.projectStatus[thread()!.project]?.stage
    if (stage) return stage
    if (!machine()) return 'Starting a machine'
    return isAwake(machine()!) ? state.live[props.id]?.starting || 'Starting the agent' : 'Waking the machine'
  }
  const saysDoing = () => {
    const last = view()?.turns.at(-1)
    return !!starts() || (!!last && unanswered(last))
  }

  createEffect(
    on(
      () => !!view() && props.id,
      (id) => id && onCleanup(opens(id)),
    ),
  )

  let scroller!: HTMLDivElement
  const [stick, setStick] = createSignal(true)
  let byHand = 0
  let pending: { anchor: string; offset: number } | null = null
  let restoreFrame = 0
  let lastTop = 0
  let saveTimer: number | undefined
  let latest: { id: string; place: ThreadPlace } | null = null
  const touched = () => (byHand = Date.now())
  const scrollBy = (by: number) => {
    touched()
    scroller.scrollTop += by
  }
  const fromBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight
  const atEnd = () => fromBottom() < 2
  let held: { card: HTMLElement; top: number; at: number } | undefined
  const fromTop = (card: HTMLElement) => card.getBoundingClientRect().top - scroller.getBoundingClientRect().top
  const seesCard = (card: HTMLElement) => {
    const top = fromTop(card)
    return top + card.offsetHeight > 32 && top < scroller.clientHeight - 32
  }
  const holdCard = () => {
    if (!pending && held?.card.isConnected && seesCard(held.card)) return
    const card = pending ? undefined : [...scroller.querySelectorAll<HTMLElement>('[data-waiting]')].find(seesCard)
    held = card && { card, top: fromTop(card), at: scroller.scrollTop }
    scroller.style.overflowAnchor = card ? 'none' : ''
  }
  const keepCard = () => {
    if (!held?.card.isConnected || pending) return false
    const { card } = held
    const top = held.top - (scroller.scrollTop - held.at)
    if (Math.abs(fromTop(card) - top) > 0.5) {
      scroller.scrollTop += fromTop(card) - top
      lastTop = scroller.scrollTop
    }
    const kept = Math.abs(fromTop(card) - top) < 2
    held = { card, top: kept ? top : fromTop(card), at: scroller.scrollTop }
    holdCard()
    if (held) setStick(atEnd())
    return !!held
  }
  const follow = () => {
    if (!scroller || !stick() || keepCard()) return
    scroller.scrollTop = scroller.scrollHeight
    lastTop = scroller.scrollTop
    holdCard()
  }
  const toBottom = () => {
    follow()
    requestAnimationFrame(follow)
  }
  const keepPlace = (change: () => void) => {
    const back = stick() || pending ? undefined : heldPlace(scroller)
    change()
    if (back?.()) lastTop = scroller.scrollTop
    holdCard()
  }
  const resting = createResting(() => scroller, keepPlace)
  let oldest: number | undefined
  let drawnFirst: ReadonlySet<string> | undefined
  const restsAtFirst = (t: TurnView) => {
    if (oldest !== undefined) return !!t.seq && t.seq < oldest
    if (!drawnFirst?.size)
      drawnFirst = new Set(
        drawnAtFirst(
          untrack(() => view()?.turns ?? []),
          leftAt(),
        ).map((x) => x.id),
      )
    return !drawnFirst.has(t.id)
  }
  const firstTurn = () => view()?.turns[0]?.id
  let back: (() => boolean) | undefined
  createComputed(on(firstTurn, () => (back = scroller && oldest !== undefined && !stick() && !pending ? heldPlace(scroller) : undefined)))
  createEffect(
    on(firstTurn, () => {
      oldest = view()?.turns.find((t) => t.seq)?.seq ?? oldest
      if (back?.()) lastTop = scroller.scrollTop
      back = undefined
    }),
  )
  const outOfView = createMemo(() => cardsOutOfView(view(), state.live[props.id]?.access))
  const asking = createMemo(() => {
    const shown = openRequest(view())
    return shown && !accessAsk(shown.request) ? shown : (outOfView().find((r) => !r.response) ?? shown)
  })
  const [askSeen, setAskSeen] = createSignal(true)
  const askCard = () => {
    const id = asking()?.id
    return id && scroller ? scroller.querySelector<HTMLElement>(`[data-request="${CSS.escape(id)}"]`) : null
  }
  const checkAsk = () => {
    const card = askCard()
    if (!card || !card.getClientRects().length) return setAskSeen(!asking())
    const r = card.getBoundingClientRect()
    const s = scroller.getBoundingClientRect()
    setAskSeen(r.bottom > s.top + 32 && r.top < s.bottom - 32)
  }
  const showAsk = () => {
    showAll()
    const card = askCard()
    if (!card) return
    setStick(false)
    const r = card.getBoundingClientRect()
    const top = scroller.getBoundingClientRect().top
    const room = scroller.clientHeight - 64
    scroller.scrollTop += r.height + 16 <= room ? r.bottom - top - room : r.top - top - 16
    setStick(fromBottom() < 8)
    holdCard()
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
  createEffect(
    on(
      () => asking()?.id,
      (id) => {
        const follows = !!id && landed === props.id && stick() && !held
        requestAnimationFrame(follows ? showAsk : checkAsk)
      },
    ),
  )
  const waiting = () => {
    const ask = asking()
    if (!ask) return undefined
    return { text: accessAsk(ask.request) ? 'Asks for access.' : `Waiting for ${askedFor(ask)}.`, onShow: askSeen() ? undefined : showAsk }
  }
  const pin = (content: HTMLDivElement) => {
    let height = 0
    const ro = new ResizeObserver(() => {
      if (!scroller) return
      const grew = content.offsetHeight !== height
      height = content.offsetHeight
      if (!grew) held = undefined
      if (!keepCard()) {
        if (!pending && atEnd()) setStick(true)
        follow()
        holdCard()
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
  const [notFetched, setNotFetched] = createSignal(false)
  const earlier = () => (state.earlier[props.id] ?? null) !== null
  const nearTop = () => !!scroller && !notFetched() && !pending && !stick() && scroller.scrollTop < Math.max(800, scroller.clientHeight * 2)
  let page = { events: 0, at: 0 }
  const more = async () => {
    const from = state.earlier[props.id]
    if (from == null || fetching()) return
    setFetching(true)
    setNotFetched(false)
    const reach = Date.now() - page.at < SCROLLS_ON_MS ? Math.min(page.events * 2, MOST_EVENTS) : 0
    const got = await loadEarlier(props.id, reach ? Math.max(1, from - reach) : undefined).then(
      () => true,
      (e) => (console.warn("couldn't load earlier turns", e), false),
    )
    page = { events: from - (state.earlier[props.id] ?? 0), at: Date.now() }
    requestAnimationFrame(() => {
      setFetching(false)
      setNotFetched(!got)
      if (got && nearTop()) void more()
    })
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
    if (held) keepCard()
    const top = scroller.scrollTop
    const hand = Date.now() - byHand < 400
    const near = fromBottom() < 8
    if (top < lastTop) setStick(!hand && atEnd())
    else if (top > lastTop && near) setStick(true)
    else if (hand && !near) setStick(false)
    lastTop = top
    holdCard()
    remember()
    if (!stick()) showAll()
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
          held = undefined
          lastTop = 0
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

  createEffect(
    on(
      () => props.id,
      (id) => void recallChanges(id),
    ),
  )

  createEffect(
    on(
      () => {
        const v = view()
        const connected = state.conn === 'open'
        if (!connected || !facts.awake() || !v) return null
        return [props.id, v.turns.filter((t) => t.outcome).length] as const
      },
      (req) => {
        if (req) void refreshChanges(req[0])
      },
    ),
  )

  const [error, setError] = createSignal('')
  const find = createFind({
    thread: props.id,
    scroller: () => scroller,
    unstick: () => {
      showAll()
      setStick(false)
      pending = null
      cancelAnimationFrame(restoreFrame)
    },
  })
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

  const setupFailure = () =>
    state.projectStatus[thread()!.project]?.setups?.find((s) => s.machine === thread()!.machine && !s.ok && !s.dismissed)

  return (
    <Show when={thread()} fallback={<Missing id={props.id} />}>
      <div class="relative flex min-h-0 flex-1">
        <div
          data-ui="chat"
          data-status={liveStatus(thread()!)}
          class="flex min-w-0 flex-1 flex-col"
          classList={{ 'max-md:hidden': !!panel() }}
        >
          <Show when={!poppedOut()}>
            <PhoneHeader facts={facts} onFind={find.show} onError={setError} />
          </Show>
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
          <Show when={thread()!.hidden_at}>
            <InTrash thread={thread()!} onError={setError} />
          </Show>
          <Show when={setupFailure()}>{(f) => <SetupFailed project={thread()!.project} failure={f()} onError={setError} />}</Show>
          <div data-ui="timeline" class="@container/thread relative min-h-0 flex-1">
            <ThreadCorners facts={facts} onFind={find.show} onError={setError} />
            <div
              ref={scroller}
              onScroll={onScroll}
              onWheel={touched}
              onTouchMove={touched}
              onPointerDown={touched}
              onKeyDown={touched}
              class={`h-full overflow-y-auto ${clearsCorners().fade}`}
            >
              <div ref={pin} data-ui="content" class={`mx-auto max-w-3xl px-4 pt-7 pb-2 sm:px-6 ${clearsCorners().room}`}>
                <Show when={earlier()}>
                  <div class="pb-7 text-center">
                    <button
                      data-ui="button"
                      class="relative tap text-[12.5px] text-mute hover:text-ink disabled:pointer-events-none"
                      disabled={fetching()}
                      onClick={() => void more()}
                    >
                      {fetching()
                        ? 'Loading earlier turns…'
                        : notFetched()
                          ? "Couldn't load earlier turns. Try again"
                          : 'Show earlier turns'}
                    </button>
                  </div>
                </Show>
                <Show when={!view() && state.loading[props.id] && !starts()}>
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
                <Show when={!view() && state.loading[props.id] === false && !starts()}>
                  <div class="flex flex-col items-center gap-3 py-16 text-[13px] text-mute">
                    <p>Couldn't load this thread.</p>
                    <Btn small onClick={() => openAgain(props.id)}>
                      Try again
                    </Btn>
                  </div>
                </Show>
                <For each={view()?.preface ?? []}>
                  {(e) => (
                    <div class="pb-4">
                      <EntryView thread={props.id} entry={e} />
                    </div>
                  )}
                </For>
                <For each={rows()}>
                  {(id, i) => {
                    const t = createMemo<TurnView>((was) => {
                      const known = turnsById().get(id)
                      const p = starts()
                      return p?.client === id ? { ...asTurn(p), entries: known?.entries ?? [] } : (known ?? was!)
                    })
                    const last = () => i() === rows().length - 1
                    const showDay = () => {
                      if (!t().started) return false
                      if (i() === 0) return true
                      const prev = turnsById().get(rows()[i() - 1])
                      return !prev?.started || dayKey(prev.started) !== dayKey(t().started)
                    }
                    const rests = untrack(() => (restsAtFirst(t()) ? resting.rest(t()) : () => false))
                    const sought = () => {
                      const target = findTarget()
                      return target?.thread === props.id && (target.item === `${id}:input` || holds(t().entries, target.item))
                    }
                    createComputed(() => rests() && sought() && resting.draw(id))
                    const [justDrawn, setJustDrawn] = createSignal(untrack(rests))
                    createEffect(() => {
                      if (rests() || !untrack(justDrawn)) return
                      let frame = requestAnimationFrame(() => (frame = requestAnimationFrame(() => setJustDrawn(false))))
                      onCleanup(() => cancelAnimationFrame(frame))
                    })
                    return (
                      <Show
                        when={!rests()}
                        fallback={<section ref={(el) => resting.box(id, el)} data-turn={id} data-resting class="h-[248px]" />}
                      >
                        <Show when={unbuilt().get(id) !== WHOLE}>
                          <Show when={showDay() && veiled().get(id) !== WHOLE}>
                            <div class="mb-5 flex items-center gap-3 text-[11.5px] font-medium text-faint">
                              <span class="h-px flex-1 bg-line/70" />
                              <span>{dayLabel(t().started)}</span>
                              <span class="h-px flex-1 bg-line/70" />
                            </div>
                          </Show>
                          <Show when={!repeatsError(view()?.turns ?? [], i())}>
                            <TurnBlock
                              thread={props.id}
                              turn={t()}
                              last={last()}
                              cwd={cwd()}
                              doing={doing()}
                              sending={last() ? sending().filter((p) => p !== starts()) : undefined}
                              unbuilt={unbuilt().get(id)}
                              veiled={veiled().get(id)}
                              justDrawn={justDrawn()}
                            />
                          </Show>
                          <For each={veiled().get(id) === WHOLE ? [] : t().after}>
                            {(e) => (
                              <div class="pb-4">
                                <EntryView thread={props.id} entry={e} />
                              </div>
                            )}
                          </For>
                        </Show>
                      </Show>
                    )
                  }}
                </For>
                <RequestsOutOfView thread={props.id} requests={outOfView()} />
                <Show when={thread()!.status === 'starting' && !saysDoing()}>
                  <div class="flex items-center gap-2 pb-4 text-[13px] text-mute">
                    <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                    {doing()}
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
                class="pointer-events-auto absolute -top-11 left-1/2 flex h-8 -translate-x-1/2 items-center justify-center gap-1.5 rounded-full border border-line bg-raised px-3 text-[12.5px] max-md:size-9 max-md:p-0 text-mute shadow-[var(--shadow)] hover:text-ink"
                onClick={() => {
                  held = undefined
                  setStick(true)
                  toBottom()
                }}
              >
                <ArrowDown size={13} />
                <span class="max-md:sr-only">Jump to latest</span>
              </button>
            </div>
          </Show>
          <div ref={atBottom} class="relative">
            <Show when={!thread()!.hidden_at}>
              <Show when={nowhereToRun(thread()!)} fallback={<Composer thread={thread()!} waiting={waiting()} />}>
                {(why) => (
                  <div class="mx-auto flex max-w-3xl flex-wrap items-center gap-x-4 gap-y-2 px-4 pt-2 pb-5 text-[13px] text-mute sm:px-6">
                    <p class="min-w-0 flex-1 basis-64">{why()}</p>
                    <Show when={canMove(thread()!)}>
                      <Btn class="max-md:h-10" onClick={() => setMoving(thread()!)}>
                        Move to project
                      </Btn>
                    </Show>
                  </div>
                )}
              </Show>
            </Show>
            <Gutter side="left" onScroll={scrollBy} />
            <Gutter side="right" onScroll={scrollBy} />
          </div>
        </div>
        <Show when={panel()}>
          <LazyPane
            what="the side panel"
            onClose={() => setPanel(null)}
            class="w-80 shrink-0 border-l border-line bg-bg md:bg-pane max-md:fixed max-md:inset-0 max-md:z-30 max-md:w-full"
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
