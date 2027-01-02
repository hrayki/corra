import { For, Index, Match, Show, Switch, createEffect, createMemo, createSignal, lazy, onCleanup, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import Check from 'lucide-solid/icons/check'
import RotateCcw from '~glyph/arrow-counter-clockwise'
import Circle from 'lucide-solid/icons/circle'
import CircleDot from 'lucide-solid/icons/circle-dot'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Bell from '~glyph/bell'
import Copy from '~glyph/copy-simple'
import GitFork from '~glyph/git-fork'
import Undo2 from '~glyph/arrow-u-up-left'
import Pencil from '~glyph/pencil-simple'
import X from 'lucide-solid/icons/x'
import Minus from 'lucide-solid/icons/minus'
import Minimize2 from '~glyph/arrows-in-simple'
import { call, waitsForHub, withdraw } from '../lib/transport'
import { loadFold, loadItemDetail, restoreDraft } from '../lib/feed'
import { onceBack, ranByThisAgent, state, threadCaps, threadHarness } from '../lib/state'
import { canFork } from '../lib/harness'
import { toastHere } from '../lib/toast'
import { copyText } from '../lib/clipboard'
import { copies, offers, pathItems } from './rightclick'
import { forkThread } from '../lib/changeThread'
import {
  hubNote,
  senderOf,
  readNote,
  isCompactCommand,
  isCompaction,
  isSaid,
  parts,
  unanswered,
  type Entry,
  type ItemView,
  type Part,
  type RequestView,
  type TurnView,
} from '../lib/timeline'
import { BLOCK, WHOLE, blocksOf } from '../lib/fill'
import type { InputPart } from '../proto/InputPart'
import type { Pending } from '../lib/model'
import { clock, duration, epochMs, fullTimestamp, timeOfDay, tokens } from '../lib/format'
import { Btn } from './controls'
import { Thumbs } from './pictures'
import { ToolDetail } from './tools'
import { kindsIn, linesChanged, nowDoing, stepFile, stepKind, toolSummary } from '../lib/steps'
import { LineCount, StepGlyph, StepPile, StepWhat } from './step'
import { AgentRow, ThreadRow } from './Agents'
import { isAgentCall, runningHere, startedThreads } from '../lib/agents'
import { holds } from '../lib/find'
import { findTarget } from './Find'
import { DownloadCard } from './DownloadCard'
import { ShownCard } from './ShownCard'
import { Markdown } from './Markdown'
import { RequestCard } from './Requests'
import { arrives } from '../lib/arrived'
import { holdsTurn } from '../lib/status'
import { go } from '../lib/nav'
import { href } from '../lib/route'
import { StatusMark } from './status'
import { Meter } from './meter'
import { mcpParts } from '../lib/toolnames'
import { mcpOfThread, needsTheUser } from '../lib/mcp'
import type { Progress } from '../proto/Progress'
import { lazyPart } from '../lib/version'
import { ThreadMark } from './agentmark'
import { isManager } from '../lib/managers'
import { projectLabel } from '../lib/machines'
import { errorText } from '../lib/action'

const SignInLines = lazy(lazyPart(() => import('./SignInLines').then((m) => ({ default: m.SignInLines }))))
const AppCard = lazy(lazyPart(() => import('./AppCard').then((m) => ({ default: m.AppCard }))))

const isLimit = (text?: string) => !!text && /limit/i.test(text) && /reset/i.test(text)

const stepsOf = (p: Part) => (p.type === 'work' ? p.entries : undefined)
const entryOf = (p: Part) => (p.type === 'entry' ? p.entry : undefined)

const worked = (outcome?: string) => (outcome === 'interrupted' ? 'Stopped after' : 'Worked for')

export function TurnBlock(props: {
  thread: string
  turn: TurnView
  last: boolean
  cwd?: string
  root?: string
  kids?: Map<string, ItemView[]>
  readonly?: boolean
  doing?: string
  sending?: Pending[]
  unbuilt?: number
  veiled?: number
  justDrawn?: boolean
}) {
  const top = createMemo(() => props.turn.entries.filter((e) => !(e.type === 'item' && e.item.parent && e.item.parent !== props.root)))
  const lastReply = () =>
    top()
      .flatMap((e) => (e.type === 'item' && e.item.body.type === 'agent_message' ? [e.item.body.text] : []))
      .at(-1)
  const children = createMemo(() => {
    if (props.kids) return props.kids
    const m = new Map<string, ItemView[]>()
    for (const e of props.turn.entries) {
      if (e.type === 'item' && e.item.parent) {
        const l = m.get(e.item.parent) ?? []
        l.push(e.item)
        m.set(e.item.parent, l)
      }
    }
    return m
  })
  const done = () => !!props.turn.outcome
  const compactOnly = createMemo(
    () => isCompactCommand(props.turn.input) && props.turn.entries.every((e) => isCompaction(e) || e.type === 'notice'),
  )
  const shown = createMemo(() => parts(top(), done()))
  const latest = () => (done() ? -1 : shown().findLastIndex((p) => p.type === 'work' || !isSaid(p.entry)))
  const stepsIn = (es: Entry[]) => {
    let n = 0
    const walk = (items: ItemView[]) => {
      for (const it of items) {
        if (it.body.type === 'tool_call') n++
        walk(children().get(it.id) ?? [])
      }
    }
    for (const e of es) {
      if (e.type === 'fold') n += e.fold.steps
      else if (e.type === 'item') {
        if (e.item.body.type === 'tool_call') n++
        walk(children().get(e.item.id) ?? [])
      }
    }
    return n
  }
  const took = () => (props.turn.ended && props.turn.started ? duration(props.turn.ended - props.turn.started) : '')
  const render = (e: Entry) => <EntryView thread={props.thread} entry={e} kids={children()} cwd={props.cwd} ended={done()} />
  const sought = () => {
    const t = findTarget()
    return !!t && t.thread === props.thread && (t.item === `${props.turn.id}:input` || holds(props.turn.entries, t.item))
  }
  const inNeed = () => {
    const t = state.threads[props.thread]
    const until = props.turn.ended ?? Infinity
    return t ? mcpOfThread(t).flatMap(({ server }) => (needsTheUser(server.state) && server.state.since <= until ? [server] : [])) : []
  }
  const limitedTurn = () => props.turn.resetsAt !== undefined || isLimit(props.turn.error)
  return (
    <section
      data-turn={props.turn.id}
      tabIndex={-1}
      class="group/turn outline-none"
      classList={{ 'pb-7': !compactOnly(), 'pb-5': compactOnly(), hidden: props.veiled === WHOLE }}
      style={{
        'content-visibility': props.last || sought() || props.justDrawn ? 'visible' : 'auto',
        'contain-intrinsic-size': 'auto 220px',
      }}
    >
      <Show when={!compactOnly()}>
        <Show
          when={props.turn.input.length > 0}
          fallback={
            <Show when={!props.root}>
              <div class="mb-4">
                <HubNote text={props.turn.cause ?? 'Continued on its own.'} />
              </div>
            </Show>
          }
        >
          <UserMessage thread={props.thread} turn={props.turn} readonly={props.readonly} />
        </Show>
      </Show>
      <Show when={!done() || top().length > 0}>
        <div class="space-y-3">
          <Index each={Array.from({ length: blocksOf(shown().length) })}>
            {(_, block) => (
              <Show when={block >= (props.unbuilt ?? 0)}>
                <div class="space-y-3" classList={{ hidden: block < (props.veiled ?? 0) }}>
                  <Index each={shown().slice(block * BLOCK, (block + 1) * BLOCK)}>
                    {(p, i) => (
                      <Show
                        when={stepsOf(p())}
                        fallback={
                          <Show when={entryOf(p())} keyed>
                            {render}
                          </Show>
                        }
                      >
                        {(run) => (
                          <Steps
                            thread={props.thread}
                            entries={run()}
                            current={block * BLOCK + i === latest()}
                            live={!done()}
                            count={stepsIn}
                            render={render}
                          />
                        )}
                      </Show>
                    )}
                  </Index>
                </div>
              </Show>
            )}
          </Index>
          <Show when={!done()}>
            <For each={props.sending}>
              {(p) => (
                <Said parts={p.parts} note={waitsForHub(p.client) ? undefined : 'Sending'}>
                  <WaitsForHub message={p.client} />
                </Said>
              )}
            </For>
            <Show when={props.last && unanswered(props.turn) && !waitsForHub(props.turn.id)}>
              <Show
                when={compactOnly()}
                fallback={
                  <div class="flex min-h-6 items-center gap-2 text-[13px] text-mute">
                    <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                    {props.doing ?? 'Working'}
                  </div>
                }
              >
                <CompactionLine running since={props.turn.started} />
              </Show>
            </Show>
          </Show>
        </div>
      </Show>
      <Show when={props.last && !props.readonly && !props.root && inNeed().length}>
        <SignInLines servers={inNeed()} />
      </Show>
      <Show when={props.turn.error && !props.turn.entries.some((e) => e.type === 'notice' && e.text === props.turn.error)}>
        <div
          class="mt-3 rounded-xl border px-3.5 py-2.5 text-[13px]"
          classList={{
            'border-bad/30 bg-bad/5 text-bad': !limitedTurn(),
            'border-warn/40 bg-warn/10 text-ink': limitedTurn(),
          }}
        >
          <Show when={props.turn.resetsAt} fallback={props.turn.summary ?? props.turn.error}>
            {(at) => (
              <span>
                You've hit {props.turn.by ?? threadHarness(props.thread).name}'s usage limit.{' '}
                {epochMs(at()) > Date.now() ? `It resets at ${clock(epochMs(at()))}.` : `It reset at ${clock(epochMs(at()))}.`}
              </span>
            )}
          </Show>
          <Show when={props.turn.resetsAt !== undefined || props.turn.summary}>
            <details class="group/details mt-1">
              <summary class="relative tap w-fit text-[12px] text-mute hover:text-ink">Details</summary>
              <pre class="mt-1.5 font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words text-mute">{props.turn.error}</pre>
            </details>
          </Show>
          <Show when={props.turn.sessionLost}>
            <div class="mt-2.5">
              <Btn
                small
                kind="primary"
                onClick={() =>
                  isManager(state.threads[props.thread])
                    ? go({ kind: 'new-manager' })
                    : go({ kind: 'new', project: state.projects[state.threads[props.thread]?.project ?? '']?.name })
                }
              >
                {isManager(state.threads[props.thread]) ? 'Start a new manager' : 'Start fresh thread'}
              </Btn>
            </div>
          </Show>
        </div>
      </Show>
      <Show when={done() && !compactOnly() && top().length > 0 && (props.turn.ended || took())}>
        <div class="mt-2 flex items-center gap-1.5 text-[11.5px] text-faint md:h-5">
          <Show when={took()}>
            <span>
              {worked(props.turn.outcome)} {took()}
            </span>
          </Show>
          <Show when={props.turn.ended}>
            {(ts) => (
              <time class={`num max-md:order-last ${stamp}`} title={fullTimestamp(ts())}>
                <Show when={took()}>· </Show>
                {timeOfDay(ts())}
              </time>
            )}
          </Show>
          <Show when={lastReply()}>
            {(reply) => (
              <span class={`${onHover} -ml-0.5 md:[&>button]:h-5 md:[&>button]:gap-1 md:[&>button]:px-1.5 md:[&>button]:text-[11.5px]`}>
                <CopyButton text={reply} />
              </span>
            )}
          </Show>
        </div>
      </Show>
    </section>
  )
}

const liftedIn = (es: Entry[], live: boolean) =>
  es.filter(
    (e) =>
      e.type === 'item' &&
      (e.item.body.type === 'download' ||
        e.item.body.type === 'shown' ||
        e.item.body.type === 'app' ||
        !!startedThreads(e.item).length ||
        (live && runningHere(e.item))),
  )

function FoldCore(props: { thread: string; label: JSX.Element; entries: () => Entry[]; live: boolean; render: (e: Entry) => JSX.Element }) {
  const [open, setOpen] = createSignal(false)
  const [loading, setLoading] = createSignal(false)
  const [failure, setFailure] = createSignal('')
  const pending = () => props.entries().find((e): e is Extract<Entry, { type: 'fold' }> => e.type === 'fold')
  const kinds = createMemo(() => {
    const found = kindsIn(
      props
        .entries()
        .flatMap((e) =>
          e.type === 'fold'
            ? e.fold.tools.map((name) => ({ name }))
            : e.type === 'item' && e.item.body.type === 'tool_call'
              ? [{ name: e.item.body.name, input: e.item.body.input }]
              : [],
        ),
    )
    return found.length ? found : (['think'] as const)
  })
  const fetch = () => {
    const p = pending()
    if (!p || loading()) return
    setLoading(true)
    setFailure('')
    void loadFold(props.thread, p.fold)
      .catch((e) => setFailure(errorText(e)))
      .finally(() => setLoading(false))
  }
  createEffect(() => {
    if (open() && pending() && !loading() && !failure()) fetch()
  })
  return (
    <>
      <button
        data-ui="button"
        class="-ml-px inline-flex h-[30px] items-center gap-2 rounded-full border border-line bg-panel pr-2.5 pl-[3px] text-[12.5px] text-mute transition-colors hover:border-faint hover:text-ink max-md:h-9 max-md:pl-1.5"
        aria-expanded={open()}
        onClick={() => setOpen(!open())}
      >
        <StepPile kinds={kinds()} />
        <span>{props.label}</span>
        <ChevronDown size={13} class="-ml-0.5 transition-transform duration-150" classList={{ 'rotate-180': open() }} />
      </button>
      <Show when={open()}>
        <Show
          when={pending()}
          fallback={
            <div class="mt-3 space-y-2.5 border-l border-line pl-4">
              <For each={props.entries()}>{props.render}</For>
            </div>
          }
        >
          <div class="mt-3 border-l border-line pl-4 text-[12.5px] text-mute">
            <Show when={failure()} fallback={<span class="pulse">Loading steps…</span>}>
              <span class="text-bad">{failure()}</span>
              <button data-ui="button" type="button" class="ml-2 underline hover:text-ink" onClick={() => setFailure('')}>
                Retry
              </button>
            </Show>
          </div>
        </Show>
      </Show>
      <Show when={!open() && liftedIn(props.entries(), props.live).length > 0}>
        <div class="mt-3 space-y-3">
          <For each={liftedIn(props.entries(), props.live)}>{props.render}</For>
        </div>
      </Show>
    </>
  )
}

function Steps(props: {
  thread: string
  entries: Entry[]
  current: boolean
  live: boolean
  count: (es: Entry[]) => number
  render: (e: Entry) => JSX.Element
}) {
  const folded = () => (props.current ? props.entries.slice(0, -1) : props.entries)
  const count = () => props.count(folded())
  return (
    <div class="space-y-2.5">
      <Show when={folded().length > 0}>
        <div>
          <FoldCore
            thread={props.thread}
            label={count() === 0 ? 'Thought' : `${count()} ${count() === 1 ? 'step' : 'steps'}`}
            entries={folded}
            live={props.live}
            render={props.render}
          />
        </div>
      </Show>
      <Show when={props.current && props.entries[props.entries.length - 1]} keyed>
        {(latest: Entry) => props.render(latest)}
      </Show>
    </div>
  )
}

type CompactionBody = Extract<ItemView['body'], { type: 'compaction' }>

function CompactionLine(props: { body?: Partial<CompactionBody>; running?: boolean; stopped?: boolean; since?: number }) {
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    if (!props.running) return
    setNow(Date.now())
    const id = window.setInterval(() => setNow(Date.now()), 1000)
    onCleanup(() => clearInterval(id))
  })
  const label = () => {
    const b = props.body ?? {}
    if (props.running) return ['Compacting', props.since ? duration(now() - props.since) : ''].filter(Boolean).join(' · ')
    if (props.stopped) return 'Compaction stopped'
    if (b.error) return `Compaction failed · ${b.error}`
    const size =
      b.pre_tokens && b.post_tokens
        ? `${tokens(b.pre_tokens)} → ${tokens(b.post_tokens)} tokens`
        : b.pre_tokens
          ? `from ${tokens(b.pre_tokens)} tokens`
          : ''
    return [b.trigger === 'auto' ? 'Auto-compacted' : 'Compacted', size, b.duration_ms ? duration(b.duration_ms) : '']
      .filter(Boolean)
      .join(' · ')
  }
  return (
    <div
      role="separator"
      class="flex items-center gap-3 py-1 text-[12px] font-medium"
      classList={{ 'text-faint': !props.body?.error, 'text-bad': !!props.body?.error }}
    >
      <span class="h-px min-w-6 flex-1 bg-line/70" />
      <span class="num min-w-0 text-center text-balance">
        <Show when={props.running} fallback={<Minimize2 size={12} class="mr-1.5 inline-block align-[-1px]" />}>
          <span class="mr-1.5 inline-block size-1.5 rounded-full bg-accent pulse align-[1px]" />
        </Show>
        {label()}
      </span>
      <span class="h-px min-w-6 flex-1 bg-line/70" />
    </div>
  )
}

const actionBtn =
  'relative tap inline-flex h-7 items-center gap-1.5 rounded-lg px-2 text-[12.5px] text-mute hover:bg-ink/[0.05] hover:text-ink disabled:pointer-events-none disabled:opacity-40'

function CopyButton(props: { text: () => string; label?: string }) {
  const [done, setDone] = createSignal(false)
  return (
    <button
      data-ui="button"
      type="button"
      class={actionBtn}
      onClick={() =>
        void copyText(props.text()).then((copied) => {
          if (!copied) return
          setDone(true)
          setTimeout(() => setDone(false), 1200)
        })
      }
    >
      <Show when={done()} fallback={<Copy size={13} />}>
        <Check size={13} />
      </Show>
      {done() ? 'Copied' : (props.label ?? 'Copy')}
    </button>
  )
}

const stamp = 'transition-opacity duration-100 opacity-0 group-hover/turn:opacity-100 group-focus-within/turn:opacity-100'

const onHover = 'transition-opacity duration-100 md:opacity-0 md:group-hover/turn:opacity-100 md:focus-within:opacity-100'

const actionRow = `flex flex-wrap items-center gap-0.5 ${onHover}`

function NotRead(props: { thread: string; input: InputPart[] }) {
  const [error, setError] = createSignal('')
  const [sent, setSent] = createSignal(false)
  const [sending, setSending] = createSignal(false)
  const again = () => {
    const s = state.threads[props.thread]?.status
    setError('')
    setSending(true)
    call({
      op: 'send',
      thread: props.thread,
      input: props.input,
      queue: !!s && holdsTurn(s),
      client_id: crypto.randomUUID(),
    })
      .then(() => setSent(true))
      .catch((e) => setError(errorText(e)))
      .finally(() => setSending(false))
  }
  return (
    <div class="flex items-center justify-end gap-1 text-[12.5px] text-faint">
      <span>{error() || 'Not read'}</span>
      <Show when={!state.threads[props.thread]?.hidden_at}>
        <button data-ui="button" type="button" class={actionBtn} disabled={sent() || sending()} onClick={again}>
          <RotateCcw size={13} />
          {sent() ? 'Sent again' : 'Send again'}
        </button>
      </Show>
    </div>
  )
}

function WaitsForHub(props: { message: string }) {
  return (
    <Show when={waitsForHub(props.message)}>
      <div class="flex flex-wrap items-center justify-end gap-0.5 text-[12.5px] text-faint">
        <span class="pr-1">{onceBack('send')}</span>
        <button data-ui="button" type="button" class={actionBtn} onClick={() => withdraw(props.message, true)}>
          <Pencil size={13} />
          Edit
        </button>
        <button data-ui="button" type="button" class={actionBtn} onClick={() => withdraw(props.message, false)}>
          <X size={13} />
          Remove
        </button>
      </div>
    </Show>
  )
}

function HubNote(props: { text: string; find?: string }) {
  const note = createMemo(() => readNote(props.text))
  const [open, setOpen] = createSignal(false)
  const sought = () => !!props.find && findTarget()?.item === props.find
  const shown = () => open() || sought()
  const line = () => (
    <>
      <Show when={note().tone} fallback={<Bell size={14} class="shrink-0 text-faint" />}>
        {(tone) => <StatusMark status={tone()} />}
      </Show>
      <span class="min-w-0 truncate">
        <Show when={note().title}>
          <span class="font-medium text-ink">{note().title}</span>{' '}
        </Show>
        {note().what}
      </span>
    </>
  )
  const row = 'flex h-8 min-w-0 flex-1 items-center gap-2 pl-3 text-left'
  return (
    <div class="rounded-xl bg-ink/[0.03] text-[13px] text-mute">
      <div class="flex items-center pr-1.5">
        <Show when={note().body} fallback={<div class={row}>{line()}</div>}>
          <button data-ui="button" type="button" class={`${row} hover:text-ink`} aria-expanded={shown()} onClick={() => setOpen(!shown())}>
            {line()}
            <ChevronRight size={14} class="shrink-0 text-faint transition-transform duration-100" classList={{ 'rotate-90': shown() }} />
          </button>
        </Show>
        <Show when={note().thread}>
          {(id) => (
            <a
              href={href({ kind: 'thread', id: id() })}
              aria-label={`Open ${note().title}`}
              title="Open this thread"
              class="flex size-7 shrink-0 items-center justify-center rounded-md text-faint hover:bg-ink/5 hover:text-ink max-md:size-10"
            >
              <ArrowUpRight size={14} />
            </a>
          )}
        </Show>
      </div>
      <Show when={shown()}>
        <div ref={(el) => copies(el, 'Copy message', () => note().body)} class="px-3.5 pt-0.5 pb-3 [&_.md]:text-[13px]">
          <Markdown text={sought() ? props.text : note().body} find={props.find} />
        </div>
      </Show>
    </div>
  )
}

const said = (parts: InputPart[]) => parts.flatMap((p) => (p.type === 'text' ? [p.text] : [])).join('\n\n')

function Said(props: { parts: InputPart[]; at?: number; note?: string; find?: string; children?: JSX.Element }) {
  const line = 'num pr-0.5 text-[11.5px] text-faint'
  return (
    <div class="flex flex-col items-end gap-1">
      <Thumbs parts={props.parts} class="mb-1" />
      <Show when={props.parts.some((p) => p.type === 'text')}>
        <div
          data-ui="user-message"
          ref={(el) => copies(el, 'Copy message', () => said(props.parts))}
          data-find={props.find}
          class="max-w-[85%] rounded-2xl rounded-br-md px-4 py-2.5 text-[14px] leading-relaxed wrap-anywhere whitespace-pre-wrap"
        >
          <For each={props.parts}>{(p) => (p.type === 'text' ? <span>{p.text}</span> : null)}</For>
        </div>
      </Show>
      <Show when={props.note}>
        <span class={line}>{props.note}</span>
      </Show>
      <Show when={props.at}>
        {(ts) => (
          <time class={`${line} ${stamp}`} title={fullTimestamp(ts())}>
            {timeOfDay(ts())}
          </time>
        )}
      </Show>
      {props.children}
    </div>
  )
}

function FromThread(props: {
  from: Extract<InputPart, { type: 'sender' }>
  parts: InputPart[]
  at?: number
  find?: string
  children?: JSX.Element
}) {
  const t = () => state.threads[props.from.thread]
  const project = () => (t() ? !isManager(t()) && projectLabel(t().project) : props.from.project)
  const [whole, setWhole] = createSignal(false)
  const text = () => said(props.parts)
  const long = () => text().length > 600 || text().split('\n').length > 12
  const head = 'flex h-6 min-w-0 items-center gap-2 text-[13px]'
  const about = () => (
    <>
      <span class="min-w-0 truncate font-medium text-ink">{t()?.title ?? props.from.title}</span>
      <Show when={project()}>{(name) => <span class="max-w-2/5 shrink-0 truncate text-[12.5px] text-mute">{name()}</span>}</Show>
      <Show when={props.at}>
        {(at) => (
          <time class={`num ml-auto shrink-0 text-[11.5px] text-faint ${stamp}`} title={fullTimestamp(at())}>
            {timeOfDay(at())}
          </time>
        )}
      </Show>
    </>
  )
  return (
    <div class="mb-4">
      <div data-ui="thread-message" class="rounded-xl bg-ink/[0.03] px-3.5 pt-2.5 pb-3" ref={(el) => copies(el, 'Copy message', text)}>
        <Show when={t()} fallback={<p class={head}>{about()}</p>}>
          {(t) => (
            <a href={href({ kind: 'thread', id: t().id })} title="Open this thread" class={`group/from relative tap ${head}`}>
              <ThreadMark t={t()} status="idle" size={18} />
              {about()}
              <ArrowUpRight size={14} class="shrink-0 text-faint group-hover/from:text-ink" classList={{ 'ml-auto': !props.at }} />
            </a>
          )}
        </Show>
        <div
          ref={(el) => el.addEventListener('unclamp', () => setWhole(true))}
          data-find={props.find}
          data-clamp={long() && !whole() ? '' : undefined}
          class="mt-1 text-[14px] leading-relaxed wrap-anywhere"
          classList={{
            'max-h-[9rem] overflow-hidden [mask-image:linear-gradient(to_bottom,black_70%,transparent)]': long() && !whole(),
          }}
        >
          <Markdown text={text()} />
        </div>
        <Show when={long()}>
          <button
            data-ui="button"
            class="relative tap mt-1 text-[12.5px] font-medium text-mute hover:text-ink"
            onClick={() => setWhole(!whole())}
          >
            {whole() ? 'Show less' : 'Show more'}
          </button>
        </Show>
      </div>
      {props.children}
    </div>
  )
}

function UserMessage(props: { thread: string; turn: TurnView; readonly?: boolean }) {
  const text = () => props.turn.input.find((p) => p.type === 'text') as Extract<InputPart, { type: 'text' }> | undefined
  const texts = () => props.turn.input.filter((p) => p.type === 'text')
  const busy = () => {
    const s = state.threads[props.thread]?.status
    return !!s && holdsTurn(s)
  }
  const trashed = () => !!state.threads[props.thread]?.hidden_at
  const [whole, setWhole] = createSignal(false)
  const [confirmRewind, setConfirmRewind] = createSignal(false)
  const latest = () => state.views[props.thread]?.turns.at(-1)?.id === props.turn.id
  const ours = () => ranByThisAgent(props.thread, props.turn.seq)
  const forkable = () =>
    ours() && !!state.threads[props.thread]?.session_id && canFork(threadCaps(props.thread), latest(), !!props.turn.anchored)
  const [rewinding, setRewinding] = createSignal(false)
  const long = () => {
    const t = text()?.text ?? ''
    return t.length > 1400 || t.split('\n').length > 16
  }
  const note = () => hubNote(props.turn.input)
  const doRewind = async () => {
    setRewinding(true)
    const tell = toastHere()
    try {
      await call({ op: 'rewind_thread', thread: props.thread, turn: props.turn.id })
      restoreDraft(props.thread, [props.turn.input])
      setConfirmRewind(false)
    } catch (e) {
      tell(errorText(e))
    } finally {
      setRewinding(false)
    }
  }
  return (
    <Show
      when={note() === null && !senderOf(props.turn.input)}
      fallback={
        <Show
          when={senderOf(props.turn.input)}
          fallback={
            <div class="mb-4">
              <HubNote text={note()!} find={`${props.turn.id}:input`} />
            </div>
          }
        >
          {(from) => (
            <FromThread from={from()} parts={props.turn.input} at={props.turn.started} find={`${props.turn.id}:input`}>
              <Show when={props.turn.unread}>
                <NotRead thread={props.thread} input={props.turn.input} />
              </Show>
            </FromThread>
          )}
        </Show>
      }
    >
      <div class="relative mb-2 flex flex-col items-end gap-1" classList={{ 'md:mb-7': !confirmRewind() }}>
        <Thumbs parts={props.turn.input} class="mb-1" />
        <Show when={texts().length}>
          <div
            ref={(el) => {
              arrives(el, props.turn.outcome ? undefined : props.thread, props.turn.id, 'sent')
              copies(el, 'Copy message', () => said(props.turn.input))
            }}
            data-ui="user-message"
            class="max-w-[85%] rounded-2xl rounded-br-md px-4 py-2.5 text-[14px] leading-relaxed wrap-anywhere whitespace-pre-wrap"
          >
            <div
              ref={(el) => el.addEventListener('unclamp', () => setWhole(true))}
              data-find={`${props.turn.id}:input`}
              data-clamp={long() && !whole() ? '' : undefined}
              classList={{
                'max-h-[15.5rem] overflow-hidden [mask-image:linear-gradient(to_bottom,black_70%,transparent)]': long() && !whole(),
              }}
            >
              <For each={texts()}>{(p) => <span>{p.text}</span>}</For>
            </div>
            <Show when={long()}>
              <button data-ui="button" class="mt-1 text-[12.5px] font-medium text-mute hover:text-ink" onClick={() => setWhole(!whole())}>
                {whole() ? 'Show less' : 'Show more'}
              </button>
            </Show>
          </div>
        </Show>
        <Show when={props.turn.unread}>
          <NotRead thread={props.thread} input={props.turn.input} />
        </Show>
        <WaitsForHub message={props.turn.id} />
        <Show
          when={!confirmRewind()}
          fallback={
            <div class="mt-1 flex flex-wrap items-center justify-end gap-2 rounded-xl border border-warn/40 bg-warn/[0.06] px-3 py-1.5 text-[12.5px]">
              <span class="text-mute">Rewind thread and undo files after this?</span>
              <Btn small kind="danger" disabled={rewinding()} onClick={() => void doRewind()}>
                {rewinding() ? 'Rewinding…' : 'Rewind'}
              </Btn>
              <Btn small kind="ghost" disabled={rewinding()} onClick={() => setConfirmRewind(false)}>
                Cancel
              </Btn>
            </div>
          }
        >
          <div
            class="flex flex-wrap items-center justify-end gap-1.5 md:absolute md:top-full md:right-0 md:[&_button]:h-7"
            classList={{ hidden: waitsForHub(props.turn.id) }}
          >
            <div class={`${actionRow} justify-end`}>
              <CopyButton text={() => text()?.text ?? ''} />
              <Show when={!props.readonly && forkable()}>
                <button
                  data-ui="button"
                  type="button"
                  class={actionBtn}
                  disabled={!props.turn.outcome}
                  title="Start a new thread from this point"
                  onClick={() => {
                    const tell = toastHere()
                    void forkThread(props.thread, props.turn.id).catch((e) => tell(errorText(e)))
                  }}
                >
                  <GitFork size={13} />
                  Fork
                </button>
              </Show>
              <Show when={!props.readonly && !trashed() && ours() && threadCaps(props.thread).supports_rewind}>
                <button
                  data-ui="button"
                  type="button"
                  class={actionBtn}
                  disabled={busy()}
                  title="Remove this message and everything after it, and undo its file changes"
                  onClick={() => setConfirmRewind(true)}
                >
                  <Undo2 size={13} />
                  Rewind
                </button>
              </Show>
            </div>
            <Show when={props.turn.started > 0}>
              <time class={`num pr-0.5 text-[11.5px] text-faint ${stamp}`} title={fullTimestamp(props.turn.started)}>
                {timeOfDay(props.turn.started)}
              </time>
            </Show>
          </div>
        </Show>
      </div>
    </Show>
  )
}

export function EntryView(props: { thread: string; entry: Entry; kids?: Map<string, ItemView[]>; cwd?: string; ended?: boolean }) {
  return (
    <Switch>
      <Match when={props.entry.type === 'item' && props.entry}>
        {(e) => (
          <ItemBlock thread={props.thread} item={(e() as { item: ItemView }).item} kids={props.kids} cwd={props.cwd} ended={props.ended} />
        )}
      </Match>
      <Match when={props.entry.type === 'request' && props.entry}>
        {(e) => <RequestCard thread={props.thread} r={(e() as { request: RequestView }).request} cwd={props.cwd} />}
      </Match>
      <Match when={props.entry.type === 'compacted' && props.entry}>
        {(e) => {
          const c = e() as Extract<Entry, { type: 'compacted' }>
          return <CompactionLine body={{ trigger: c.trigger, pre_tokens: c.pre_tokens, duration_ms: c.duration_ms }} />
        }}
      </Match>
      <Match when={props.entry.type === 'notice' && props.entry}>
        {(e) => {
          const n = e() as { level: string; text: string; ts: number }
          const cut = n.text.indexOf('\n\n')
          return (
            <div
              tabIndex={-1}
              ref={(el) => copies(el, 'Copy', () => n.text)}
              class="group/note flex items-baseline justify-between gap-3 rounded-xl px-3.5 py-2 text-[13px] outline-none"
              classList={{
                'bg-bad/5 text-bad': n.level === 'error' && !isLimit(n.text),
                'bg-warn/10 text-ink': n.level === 'warning' || (n.level === 'error' && isLimit(n.text)),
                'text-mute bg-ink/[0.03]': n.level === 'info',
              }}
            >
              <div class="min-w-0 flex-1 break-words whitespace-pre-wrap">
                {cut < 0 ? n.text : n.text.slice(0, cut)}
                <Show when={cut >= 0}>
                  <div class="mt-1.5 border-l-2 border-ink/15 pl-3 text-mute">{n.text.slice(cut + 2)}</div>
                </Show>
              </div>
              <Show when={n.ts > 0}>
                <time
                  class="num shrink-0 text-[11px] text-faint opacity-0 transition-opacity duration-100 group-hover/note:opacity-100 group-focus/note:opacity-100"
                  title={fullTimestamp(n.ts)}
                >
                  {timeOfDay(n.ts)}
                </time>
              </Show>
            </div>
          )
        }}
      </Match>
    </Switch>
  )
}

function ItemBlock(props: { thread?: string; item: ItemView; kids?: Map<string, ItemView[]>; cwd?: string; ended?: boolean }) {
  const b = () => props.item.body
  const found = () => (!props.item.parent ? props.item.id : undefined)
  return (
    <Switch>
      <Match when={b().type === 'compaction' && (b() as CompactionBody)}>
        {(c) => (
          <CompactionLine
            body={c()}
            running={!props.item.done && !props.ended}
            stopped={!props.item.done && props.ended}
            since={props.item.at}
          />
        )}
      </Match>
      <Match when={b().type === 'agent_message'}>
        <div
          data-ui="agent-message"
          ref={(el) => {
            arrives(el, props.ended ? undefined : props.thread, props.item.id, 'reply')
            copies(el, 'Copy message', () => props.item.live ?? (b() as { text: string }).text)
          }}
        >
          <Markdown
            text={props.item.live ?? (b() as { text: string }).text}
            thread={props.thread}
            find={found()}
            streaming={!props.item.done && props.item.live !== undefined}
          />
        </div>
      </Match>
      <Match when={b().type === 'task_result'}>
        <div class="text-[13px] text-mute">{(b() as { text: string }).text}</div>
      </Match>
      <Match when={b().type === 'reasoning'}>
        <Reasoning item={props.item} />
      </Match>
      <Match when={startedThreads(props.item).length}>
        <div class="space-y-2.5">
          <For each={startedThreads(props.item)}>{(s) => <ThreadRow started={s} />}</For>
        </div>
      </Match>
      <Match when={b().type === 'tool_call' && isAgentCall(props.item)}>
        <AgentRow thread={props.thread} item={props.item} kids={props.kids} cwd={props.cwd} />
      </Match>
      <Match when={b().type === 'tool_call'}>
        <ToolRow thread={props.thread} item={props.item} kids={props.kids} cwd={props.cwd} ended={props.ended} />
      </Match>
      <Match when={b().type === 'todos'}>
        <div class="space-y-1 py-0.5">
          <For each={(props.item.body as { todos: { content: string; status: string; active_form?: string }[] }).todos}>
            {(t) => (
              <div class="flex items-start gap-2 text-[13px]">
                <span
                  class="mt-[3px] shrink-0"
                  classList={{
                    'text-ok': t.status === 'completed',
                    'text-accent': t.status === 'in_progress',
                    'text-faint': t.status === 'pending' || t.status === 'skipped',
                    'text-bad': t.status === 'failed',
                  }}
                >
                  {t.status === 'completed' ? (
                    <Check size={13} />
                  ) : t.status === 'in_progress' ? (
                    <CircleDot size={13} />
                  ) : t.status === 'failed' ? (
                    <X size={13} aria-label="Failed" />
                  ) : t.status === 'skipped' ? (
                    <Minus size={13} aria-label="Skipped" />
                  ) : (
                    <Circle size={13} />
                  )}
                </span>
                <span
                  classList={{
                    'text-mute line-through decoration-faint': t.status === 'completed' || t.status === 'skipped',
                    'text-mute': t.status === 'pending',
                  }}
                >
                  {t.status === 'in_progress' && t.active_form ? t.active_form : t.content}
                </span>
              </div>
            )}
          </For>
        </div>
      </Match>
      <Match when={b().type === 'download' && (b() as Extract<ItemView['body'], { type: 'download' }>)}>
        {(dl) => <DownloadCard thread={props.thread} item={dl()} cwd={props.cwd} />}
      </Match>
      <Match when={b().type === 'shown' && (b() as Extract<ItemView['body'], { type: 'shown' }>)}>
        {(shown) => <ShownCard item={shown()} />}
      </Match>
      <Match when={b().type === 'app' && (b() as Extract<ItemView['body'], { type: 'app' }>).page}>
        {(page) => <AppCard thread={props.thread ?? ''} page={page()} seq={props.item.seq} ended={props.ended} />}
      </Match>
      <Match when={b().type === 'user_message' && hubNote((b() as { content: InputPart[] }).content) !== null}>
        <HubNote text={hubNote((b() as { content: InputPart[] }).content)!} find={found()} />
      </Match>
      <Match when={b().type === 'user_message' && senderOf((b() as { content: InputPart[] }).content)}>
        {(from) => (
          <FromThread from={from()} parts={(b() as { content: InputPart[] }).content} at={props.item.at} find={found()}>
            <Show when={props.item.unread && props.thread}>
              {(t) => <NotRead thread={t()} input={(b() as { content: InputPart[] }).content} />}
            </Show>
          </FromThread>
        )}
      </Match>
      <Match when={b().type === 'user_message'}>
        <Said parts={(b() as { content: InputPart[] }).content} at={props.item.at} find={found()}>
          <Show when={props.item.unread && props.thread}>
            {(t) => <NotRead thread={t()} input={(b() as { content: InputPart[] }).content} />}
          </Show>
        </Said>
      </Match>
    </Switch>
  )
}

function Reasoning(props: { item: ItemView }) {
  const [open, setOpen] = createSignal(false)
  const text = () => props.item.live ?? (props.item.body as { text: string }).text
  const streaming = () => props.item.live !== undefined && !props.item.done
  return (
    <Show when={streaming() || text().trim()}>
      <div class="text-[13px] text-mute" ref={(el) => copies(el, 'Copy', text)}>
        <button data-ui="button" class="flex items-center gap-1 hover:text-ink" aria-expanded={open()} onClick={() => setOpen(!open())}>
          <StepGlyph kind="think" live={streaming()} class="mr-1" />
          <span classList={{ 'breathes font-medium': streaming() }}>{streaming() ? 'Thinking' : 'Thought'}</span>
          <ChevronRight size={13} class="transition-transform duration-100" classList={{ 'rotate-90': open() }} />
        </button>
        <Show when={open() || streaming()}>
          <div class="mt-1 whitespace-pre-wrap text-mute" classList={{ 'line-clamp-2': !open() }}>
            {text()}
          </div>
        </Show>
      </div>
    </Show>
  )
}

function ProgressLine(props: { now: Progress }) {
  const count = (n: number) => n.toLocaleString('en-US', { maximumFractionDigits: 1 })
  return (
    <div class="mt-1 flex min-h-[18px] items-center gap-2.5 pl-[25px] text-[12.5px] text-mute">
      <Show when={props.now.total} fallback={<span class="num shrink-0">{count(props.now.progress)}</span>}>
        {(total) => (
          <>
            <Meter full={props.now.progress / total()} tone="bg-accent" class="w-40 max-md:w-20" />
            <span class="num shrink-0">
              {count(props.now.progress)} of {count(total())}
            </span>
          </>
        )}
      </Show>
      <span class="min-w-0 truncate" title={props.now.message}>
        {props.now.message}
      </span>
    </div>
  )
}

function toolPath(input: unknown): string {
  const path = input && typeof input === 'object' && 'file_path' in input ? input.file_path : undefined
  return typeof path === 'string' ? path : ''
}

function ToolRow(props: { thread?: string; item: ItemView; kids?: Map<string, ItemView[]>; cwd?: string; ended?: boolean }) {
  const [open, setOpen] = createSignal(false)
  const [loadingDetail, setLoadingDetail] = createSignal(false)
  const [detailErr, setDetailErr] = createSignal('')
  const body = () => props.item.body as Extract<ItemView['body'], { type: 'tool_call' }>
  const summary = createMemo(() => toolSummary(body().name, body().input, props.item.liveInput, props.cwd))
  const status = () => body().status
  const running = () => status() === 'running' && !props.ended
  const kids = () => props.kids?.get(props.item.id) ?? []
  const outside = () => (mcpParts(body().name)?.server ?? 'corra') !== 'corra'
  const deferred = () => !!body().output?.deferred
  const fetchDetail = () => {
    if (!deferred() || !props.thread || !props.item.seq || loadingDetail()) return
    setLoadingDetail(true)
    setDetailErr('')
    void loadItemDetail(props.thread, props.item.id, props.item.seq)
      .catch((e) => setDetailErr(errorText(e)))
      .finally(() => setLoadingDetail(false))
  }
  const toggle = () => {
    const next = !open()
    setOpen(next)
    if (next) fetchDetail()
  }
  return (
    <div
      data-ui="tool-call"
      data-status={status()}
      ref={(el) => arrives(el, props.ended ? undefined : props.thread, props.item.id, 'step')}
    >
      <button
        data-ui="button"
        ref={(el) =>
          offers(el, () => {
            const { detail, full } = summary()
            const path = stepFile(body().name, detail) && toolPath(body().input)
            if (path) return pathItems(props.thread, path)
            return full || detail ? [{ label: 'Copy', onSelect: () => void copyText(full || detail) }] : []
          })
        }
        class="group/step flex min-h-[22px] w-full items-center gap-2 text-left text-[13px] leading-[1.5]"
        aria-expanded={open()}
        onClick={toggle}
      >
        <StepGlyph kind={stepKind(body().name, body().input)} live={running()} />
        <Show when={!summary().told}>
          <span
            classList={{
              'shrink-0': !outside(),
              'text-mute': !running(),
              'breathes font-medium': running(),
              'min-w-0 font-mono text-[12px] wrap-anywhere': outside(),
            }}
          >
            {running() && !outside() ? nowDoing(summary().verb) : summary().verb}
          </span>
        </Show>
        <StepWhat name={body().name} detail={summary().detail} plain={summary().plain} live={running() && !!summary().told} />
        <Show when={status() === 'failed'}>
          <span class="shrink-0 text-[11.5px] text-bad">failed</span>
        </Show>
        <Show when={status() === 'denied'}>
          <span class="shrink-0 text-[11.5px] text-warn">denied</span>
        </Show>
        <Show when={kids().filter((k) => k.body.type === 'tool_call').length}>
          {(n) => <span class="shrink-0 text-[11.5px] text-faint">{n() === 1 ? '1 step' : `${n()} steps`}</span>}
        </Show>
        <Show when={status() === 'completed' && linesChanged(body().input)}>
          {(n) => <LineCount added={n().added} removed={n().removed} />}
        </Show>
      </button>
      <Show when={running() && props.item.progress}>{(now) => <ProgressLine now={now()} />}</Show>
      <Show when={open()}>
        <div class="mt-1.5 mb-1">
          <Show
            when={!deferred()}
            fallback={
              <div class="flex items-center gap-2 rounded-lg border border-line bg-panel/60 px-3 py-2 text-[12px] text-mute">
                <Show
                  when={!detailErr()}
                  fallback={
                    <>
                      <span class="text-bad">{detailErr()}</span>
                      <button data-ui="button" type="button" class="underline hover:text-ink" onClick={fetchDetail}>
                        Retry
                      </button>
                    </>
                  }
                >
                  <span>{loadingDetail() ? 'Loading full output…' : 'Output deferred'}</span>
                </Show>
              </div>
            }
          >
            <ToolDetail name={body().name} input={body().input} output={body().output} />
          </Show>
          <Show when={kids().length > 0}>
            <div class="mt-2 space-y-2 border-l border-line pl-3">
              <For each={kids()}>{(c) => <ItemBlock thread={props.thread} item={c} kids={props.kids} cwd={props.cwd} />}</For>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  )
}
