import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import type { Step } from '../proto/Step'
import type { Thread } from '../proto/Thread'
import { closeThread, openThread } from '../lib/feed'
import { ago, duration } from '../lib/format'
import { harnessOf, liveStatus, state, threadWord } from '../lib/state'
import { go } from '../lib/nav'
import { href } from '../lib/route'
import { shownStatus, working, type Shown } from '../lib/status'
import { linesChanged, nowDoing, stepFile, stepKind, toolSummary } from '../lib/steps'
import { threadCwd } from '../lib/threadFacts'
import { ownFolder } from '../lib/machines'
import { unread } from '../lib/seen'
import type { RequestView, TurnView } from '../lib/timeline'
import { AgentMark } from './agentmark'
import { Btn } from './controls'
import { ProjectIcon } from './icons'
import { Markdown } from './Markdown'
import { RequestCard } from './Requests'
import { LineCount, StepGlyph, StepWhat } from './step'

const shownOf = (t: Thread): Shown => shownStatus(liveStatus(t), unread(t), false, !!t.settled_at)

const RANK: Record<Shown, number> = { waiting: 0, asks: 0, running: 1, starting: 1, background: 1, done: 2, error: 3, idle: 4 }

const FEWEST = 206
const GAP = 12
const MOVES = { duration: 320, easing: 'cubic-bezier(0.2, 0.8, 0.3, 1)' }

const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches

function open(t: Thread, card: HTMLElement) {
  const show = () => go({ kind: 'thread', id: t.id })
  if (!document.startViewTransition || still()) return show()
  card.style.viewTransitionName = 'zoom'
  const change = document.startViewTransition(() => {
    show()
    const page = document.querySelector<HTMLElement>('main')
    if (page) page.style.viewTransitionName = 'zoom'
  })
  void change.finished.finally(() => document.querySelector<HTMLElement>('main')?.style.removeProperty('view-transition-name'))
}

export function AllAgents() {
  const live = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => !t.hidden_at && !t.settled_at && shownOf(t) !== 'idle')
      .sort((a, b) => RANK[shownOf(a)] - RANK[shownOf(b)] || a.created_at - b.created_at),
  )
  const ids = createMemo(() => live().map((t) => t.id))
  const count = (test: (s: Shown) => boolean) => live().filter((t) => test(shownOf(t))).length
  const said = () => {
    const busy = count(working)
    const asks = count((s) => s === 'waiting' || s === 'asks')
    const failed = count((s) => s === 'error')
    const done = count((s) => s === 'done')
    return [
      busy && `${busy} working`,
      asks && `${asks} ${asks === 1 ? 'needs' : 'need'} you`,
      failed && `${failed} failed`,
      done && `${done} done`,
    ]
      .filter(Boolean)
      .join(', ')
  }
  let grid: HTMLDivElement | undefined
  let places = new Map<string, [left: number, top: number]>()
  createEffect(() => {
    ids()
    queueMicrotask(() => {
      const now = new Map<string, [number, number]>()
      for (const card of grid?.querySelectorAll<HTMLElement>('[data-card]') ?? []) {
        const id = card.dataset.card!
        const at: [number, number] = [card.offsetLeft, card.offsetTop]
        const was = places.get(id)
        now.set(id, at)
        if (still() || (was && was[0] === at[0] && was[1] === at[1])) continue
        if (was) card.animate([{ transform: `translate(${was[0] - at[0]}px, ${was[1] - at[1]}px)` }, { transform: 'none' }], MOVES)
        else if (places.size)
          card.animate(
            [
              { opacity: 0, transform: 'scale(0.96)' },
              { opacity: 1, transform: 'none' },
            ],
            MOVES,
          )
      }
      places = now
    })
  })
  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="px-4 pt-4 pb-10 sm:px-6 md:pt-5">
        <div class="mb-4 flex items-center gap-2 md:pl-0.5">
          <a
            href={href({ kind: 'home' })}
            data-nav="back"
            aria-label="Back"
            class="-ml-1 flex size-9 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[19px] font-semibold tracking-tight">All agents</h1>
          <span class="translate-y-px text-[13px] text-mute">{said()}</span>
        </div>
        <Show when={ids().length} fallback={<Quiet />}>
          <div ref={grid} class="relative grid auto-rows-[1px] grid-cols-[repeat(auto-fill,minmax(min(100%,320px),1fr))] gap-x-3">
            <For each={ids()}>{(id) => <Show when={state.threads[id]}>{(t) => <Card t={t()} />}</Show>}</For>
          </div>
        </Show>
      </div>
    </div>
  )
}

function Quiet() {
  return (
    <div class="flex flex-col items-center gap-4 pt-[18vh] text-center text-[14px] text-mute">
      <p>No agent is working, and nothing waits for you.</p>
      <Btn kind="primary" onClick={() => go({ kind: 'new' })}>
        New thread
      </Btn>
    </div>
  )
}

function Card(props: { t: Thread }) {
  let card!: HTMLElement
  const status = () => shownOf(props.t)
  const project = () => state.projects[props.t.project]
  const folder = () => ownFolder(props.t)
  const [rows, setRows] = createSignal(FEWEST + GAP)
  onMount(() => {
    const size = new ResizeObserver(() => setRows(Math.ceil(card.offsetHeight) + GAP))
    size.observe(card)
    onCleanup(() => size.disconnect())
  })
  return (
    <article
      ref={card}
      style={{ 'grid-row-end': `span ${rows()}`, 'min-height': `${FEWEST}px` }}
      data-card={props.t.id}
      data-ui="agent-card"
      data-status={status()}
      class="agent-card group/agent relative flex min-w-0 flex-col self-start rounded-2xl border border-line bg-raised p-3.5 transition-[border-color,box-shadow,translate] duration-200"
    >
      <div class="flex items-center gap-3">
        <AgentMark agent={props.t.agent} status={status()} size={32} />
        <div class="min-w-0 flex-1">
          <a
            href={href({ kind: 'thread', id: props.t.id })}
            title={props.t.title}
            class="block truncate text-[14px] leading-5 font-semibold after:absolute after:inset-0 after:rounded-2xl"
            onClick={(e) => {
              if (e.metaKey || e.ctrlKey || e.shiftKey || e.button) return
              e.preventDefault()
              open(props.t, card)
            }}
          >
            <span class="sr-only">{`${threadWord(props.t, status())}, ${harnessOf(props.t.agent).name}: `}</span>
            {props.t.title}
          </a>
          <div class="flex items-center gap-1.5 text-[12px] leading-[18px] text-mute">
            <ProjectIcon project={project()} size={14} />
            <span class="truncate">{[project()?.name ?? 'Other', folder()].filter(Boolean).join(' · ')}</span>
          </div>
        </div>
        <span class="num shrink-0 self-start text-[12px] leading-5 text-faint">{ago(props.t.updated_at)}</span>
      </div>
      <Switch fallback={<Feed t={props.t} status={status()} />}>
        <Match when={status() === 'waiting' || status() === 'asks'}>
          <Watched thread={props.t.id}>
            <Asks t={props.t} />
          </Watched>
        </Match>
        <Match when={status() === 'done' || status() === 'error'}>
          <Watched thread={props.t.id}>
            <Ended t={props.t} failed={status() === 'error'} />
          </Watched>
        </Match>
      </Switch>
    </article>
  )
}

function Watched(props: { thread: string; children: JSX.Element }) {
  const id = props.thread
  openThread(id)
  onCleanup(() => closeThread(id))
  return <>{props.children}</>
}

function Feed(props: { t: Thread; status: Shown }) {
  const steps = createMemo(() => state.doing[props.t.id] ?? [])
  const ids = createMemo(() => steps().map((s) => s.id))
  return (
    <div class="agent-feed mt-2 flex min-h-0 flex-1 flex-col justify-end overflow-hidden">
      <For each={ids()} fallback={<span class="breathes w-fit text-[13px] font-medium">{threadWord(props.t, props.status)}</span>}>
        {(id) => (
          <Show when={steps().find((s) => s.id === id)}>
            {(s) => <FeedLine cwd={threadCwd(props.t.id)} step={s()} last={ids().at(-1) === id} />}
          </Show>
        )}
      </For>
    </div>
  )
}

function FeedLine(props: { step: Step; cwd: string; last: boolean }) {
  const said = createMemo(() => toolSummary(props.step.name, props.step.input, undefined, props.cwd))
  const running = () => props.step.status === 'running'
  return (
    <div
      class="doing flex h-[26px] shrink-0 items-center gap-2 text-[13px] transition-opacity duration-300"
      classList={{ 'opacity-60': !props.last }}
    >
      <StepGlyph kind={stepKind(props.step.name, props.step.input)} live={running()} />
      <Show when={!said().told}>
        <span class="shrink-0 text-mute">{running() ? nowDoing(said().verb) : said().verb}</span>
      </Show>
      <StepWhat name={props.step.name} detail={said().detail} plain={said().plain} short />
      <Show when={!running()}>
        <LineCount added={props.step.added} removed={props.step.removed} />
      </Show>
    </div>
  )
}

const turnsOf = (thread: string): TurnView[] => state.views[thread]?.turns ?? []

const Loading = () => <span class="appear-late mt-auto h-4 w-2/3 rounded-sm bg-ink/[0.06] pulse" />

function longAsk(r: RequestView): string | undefined {
  const asked = r.request
  if (asked.type === 'plan_approval') return 'The plan is ready for you to read.'
  if (asked.type === 'question' && asked.questions.length > 1) return asked.questions.map((q) => q.question).join(' ')
  if (asked.type === 'tool_approval' && linesChanged(asked.input))
    return `Change ${stepFile(asked.tool, toolSummary(asked.tool, asked.input).detail)?.file ?? 'files'}?`
  return undefined
}

function Asks(props: { t: Thread }) {
  const open = createMemo<RequestView | undefined>(() => {
    const all = turnsOf(props.t.id).flatMap((t) => [...t.entries, ...t.after])
    return all.flatMap((e) => (e.type === 'request' && !e.request.response ? [e.request] : [])).at(0)
  })
  const id = createMemo(() => open()?.id)
  return (
    <Show when={id()} keyed fallback={<Loading />}>
      <div class="relative z-10 mt-auto min-w-0 pt-3">
        <Show when={open()}>
          {(r) => (
            <Show when={longAsk(r())} fallback={<RequestCard thread={props.t.id} r={r()} cwd={threadCwd(props.t.id)} bare />}>
              {(says) => (
                <>
                  <p class="line-clamp-4 text-[13.5px] leading-[1.5]">{says()}</p>
                  <div class="mt-3">
                    <Btn small kind="primary" onClick={() => go({ kind: 'thread', id: props.t.id })}>
                      Answer in the thread
                    </Btn>
                  </div>
                </>
              )}
            </Show>
          )}
        </Show>
      </div>
    </Show>
  )
}

function Ended(props: { t: Thread; failed: boolean }) {
  const turn = createMemo(() => turnsOf(props.t.id).findLast((t) => t.outcome))
  const reply = createMemo(() =>
    turn()
      ?.entries.flatMap((e) => (e.type === 'item' && !e.item.parent && e.item.body.type === 'agent_message' ? [e.item.body.text] : []))
      .at(-1),
  )
  const took = () => {
    const t = turn()
    return t?.ended && t.started ? duration(t.ended - t.started) : ''
  }
  return (
    <Show when={turn()} fallback={<Loading />}>
      <div class="mt-3 flex min-h-0 flex-1 flex-col justify-between">
        <Show
          when={props.failed}
          fallback={
            <div class="agent-said max-h-[104px] overflow-hidden text-[13px] [&_.md]:text-[13px] [&_.md]:leading-[1.55]">
              <Markdown text={reply() ?? ''} thread={props.t.id} />
            </div>
          }
        >
          <p class="line-clamp-4 text-[13px] break-words text-bad">{turn()?.summary ?? turn()?.error ?? threadWord(props.t, 'error')}</p>
        </Show>
        <Show when={took()}>
          <div class="mt-2 text-[12px] text-faint">
            {props.failed ? 'Stopped after' : 'Worked for'} {took()}
          </div>
        </Show>
      </div>
    </Show>
  )
}
