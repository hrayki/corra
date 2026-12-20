import { For, Show, createMemo, createSignal } from 'solid-js'
import { harnessOf, state } from '../../lib/state'
import { href } from '../../lib/route'
import { activeWindows, windowTone, windowValue } from '../../lib/usage'
import { byHarnessOrder } from '../../lib/harness'
import { clusters, limitLines, seriesColor, type Cluster, type LimitEvent, type LimitLine } from '../../lib/usageStats'
import type { AgentKind } from '../../proto/AgentKind'
import type { LimitReading } from '../../proto/LimitReading'
import { AgentIcon } from '../icons'
import { TEXT_TONE } from '../UsagePopover'
import { width } from './parts'

const H = 44
const LANE = 16
const GAP = 18
const SHOWN_EVENTS = 3

const when = (at: number) => new Date(at).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' })

export function LimitHistory(props: { limits: LimitReading[]; since: number; until: number; thinned: boolean }) {
  const lines = createMemo(() => limitLines(props.limits, props.since, props.until))
  const agents = createMemo(() => [...new Set(lines().map((l) => l.agent))].sort(byHarnessOrder(state.harnesses)))
  return (
    <div>
      <div class="grid grid-cols-1 gap-x-6 gap-y-6 lg:grid-cols-2">
        <For each={agents()}>
          {(agent) => {
            const current = () => activeWindows(state.usage[agent])
            const order = (l: LimitLine) => {
              const i = current().findIndex((w) => w.key === l.window)
              return i < 0 ? Number.MAX_SAFE_INTEGER : i
            }
            const mine = () =>
              lines()
                .filter((l) => l.agent === agent)
                .sort((a, b) => order(a) - order(b) || a.label.localeCompare(b.label))
            return (
              <div>
                <div class="mb-1.5 flex items-center gap-2 text-[13.5px] font-medium text-ink">
                  <AgentIcon agent={agent} />
                  {harnessOf(agent).name}
                </div>
                <div class="divide-y divide-line rounded-xl border border-line bg-raised">
                  <div class="pb-1">
                    <div class="divide-y divide-line">
                      <For each={mine()}>
                        {(line) => (
                          <WindowRow
                            line={line}
                            since={props.since}
                            until={props.until}
                            now={current().find((w) => w.key === line.window)}
                          />
                        )}
                      </For>
                    </div>
                    <Span since={props.since} />
                  </div>
                  <Events agent={agent} lines={mine()} />
                </div>
              </div>
            )
          }}
        </For>
      </div>
      <Show when={props.thinned}>
        <p class="mt-3 px-1 text-[12.5px] text-mute">This range is long, so each window shows its peaks.</p>
      </Show>
    </div>
  )
}

function Span(props: { since: number }) {
  const start = () => {
    const d = new Date(props.since)
    const day = d.toLocaleDateString([], { month: 'short', day: 'numeric' })
    return d.getHours() === 0 && d.getMinutes() === 0 ? day : `${day}, ${d.toLocaleTimeString([], { hour: 'numeric' })}`
  }
  return (
    <div class="-mt-1.5 flex gap-x-4 px-4 pb-1.5 text-[11px] text-faint" aria-hidden="true">
      <span class="hidden w-28 shrink-0 sm:block" />
      <span class="num flex flex-1 justify-between">
        <span>{start()}</span>
        <span>Now</span>
      </span>
      <span class="hidden w-14 shrink-0 sm:block" />
    </div>
  )
}

function WindowRow(props: { line: LimitLine; since: number; until: number; now?: { used_pct?: number; blocked: boolean } }) {
  let box: HTMLDivElement | undefined
  const w = width(() => box)
  const x = (at: number) =>
    ((Math.min(Math.max(at, props.since), props.until) - props.since) / Math.max(1, props.until - props.since)) * w()
  const top = () => (props.line.hits.length ? LANE : 0)
  const height = () => top() + H + (props.line.resumes.length ? LANE : 0)
  const y = (pct: number) => top() + 3 + (1 - Math.min(100, Math.max(0, pct)) / 100) * (H - 6)
  const last = () => {
    const p = props.line.points.findLast((q) => q.pct !== undefined)
    return p && { used_pct: p.pct, blocked: p.blocked }
  }
  const shown = () => props.now ?? last()
  const runs = () => {
    const out: { x0: number; x1: number; y: number; blocked: boolean }[][] = []
    let run: { x0: number; x1: number; y: number; blocked: boolean }[] = []
    props.line.points.forEach((p, i) => {
      const end = props.line.points[i + 1]?.at ?? props.until
      if (p.pct === undefined) {
        if (run.length) out.push(run)
        run = []
        return
      }
      run.push({ x0: x(p.at), x1: x(end), y: y(p.pct), blocked: p.blocked })
    })
    if (run.length) out.push(run)
    return out
  }
  const path = (run: { x0: number; x1: number; y: number }[]) =>
    run.map((s, i) => `${i === 0 ? `M${s.x0},${s.y}` : `V${s.y}`}H${s.x1}`).join('')
  const area = (run: { x0: number; x1: number; y: number }[]) => `${path(run)}V${y(0)}H${run[0].x0}Z`
  const color = () => seriesColor(props.line.agent)
  return (
    <div class="flex flex-wrap items-center gap-x-4 gap-y-1.5 px-4 py-2.5 sm:flex-nowrap">
      <div class="min-w-0 flex-1 text-[13px] text-ink sm:w-28 sm:flex-none">{props.line.label}</div>
      <Show when={shown()}>
        {(s) => (
          <div class={`num shrink-0 text-right text-[13px] font-medium sm:order-last sm:w-14 ${TEXT_TONE[windowTone(s())]}`}>
            {windowValue(s())}
          </div>
        )}
      </Show>
      <div ref={box} class="relative w-full sm:flex-1" style={{ height: `${height()}px` }} role="img" aria-label={summary(props.line)}>
        <Show when={w() > 0}>
          <svg width={w()} height={height()} class="absolute inset-0 overflow-visible">
            <line x1="0" x2={w()} y1={y(100)} y2={y(100)} class="stroke-ink/[0.08]" stroke-width="1" shape-rendering="crispEdges" />
            <line x1="0" x2={w()} y1={y(0)} y2={y(0)} class="stroke-ink/20" stroke-width="1" shape-rendering="crispEdges" />
            <For each={runs()}>
              {(run) => (
                <>
                  <For each={run.filter((s) => s.blocked)}>
                    {(s) => <rect x={s.x0} y={y(100)} width={Math.max(1, s.x1 - s.x0)} height={y(0) - y(100)} class="fill-bad/15" />}
                  </For>
                  <path d={area(run)} fill={color()} fill-opacity="0.1" />
                  <path d={path(run)} fill="none" stroke={color()} stroke-width="1.5" stroke-linejoin="round" stroke-linecap="round" />
                </>
              )}
            </For>
            <Lane events={props.line.hits} x={x} y={LANE / 2} />
            <Lane events={props.line.resumes} x={x} y={top() + H + LANE / 2} />
          </svg>
        </Show>
      </div>
    </div>
  )
}

function summary(line: LimitLine): string {
  const peak = Math.max(0, ...line.points.map((p) => p.pct ?? 0))
  const hits = line.hits.length
  return `${line.label}: peaked at ${Math.round(peak)}%${hits ? `, hit the limit ${hits === 1 ? 'once' : `${hits} times`}` : ''}`
}

function Lane(props: { events: LimitEvent[]; x: (at: number) => number; y: number }) {
  const bunched = createMemo(() => clusters(props.events, (e) => props.x(e.at), GAP))
  return (
    <For each={bunched()}>
      {(c) => (
        <Show when={c.items.length > 1} fallback={<Marker event={c.items[0]} x={c.x0} y={props.y} />}>
          <Bunch cluster={c} y={props.y} />
        </Show>
      )}
    </For>
  )
}

function Bunch(props: { cluster: Cluster<LimitEvent>; y: number }) {
  const hit = () => props.cluster.items[0].kind === 'hit'
  const title = () => {
    const c = props.cluster
    const n = c.items.length
    const span = `${when(c.items[0].at)} to ${when(c.items[n - 1].at)}`
    return hit() ? `Hit the limit ${n} times, ${span}` : `Continued after the reset ${n} times, ${span}`
  }
  return (
    <g>
      <title>{title()}</title>
      <rect
        x={props.cluster.x0 - 7}
        y={props.y - 7}
        width={props.cluster.x1 - props.cluster.x0 + 14}
        height="14"
        rx="7"
        stroke-width="2"
        class={hit() ? 'fill-bad stroke-raised' : 'fill-raised stroke-ink/70'}
      />
      <text
        x={(props.cluster.x0 + props.cluster.x1) / 2}
        y={props.y}
        dy="0.35em"
        text-anchor="middle"
        font-size="10"
        font-weight="600"
        class={`num ${hit() ? 'fill-raised' : 'fill-ink'}`}
      >
        {props.cluster.items.length}
      </text>
    </g>
  )
}

function Marker(props: { event: LimitEvent; x: number; y: number }) {
  const title = () => {
    const t = props.event.thread ? state.threads[props.event.thread]?.title : undefined
    const what = props.event.kind === 'hit' ? 'Limit hit' : 'Continued after the reset'
    return `${what}, ${when(props.event.at)}${t ? ` · ${t}` : ''}`
  }
  const dot = (
    <g>
      <circle cx={props.x} cy={props.y} r="12" fill="transparent" />
      <circle
        cx={props.x}
        cy={props.y}
        r="5"
        stroke-width="2"
        class={props.event.kind === 'hit' ? 'fill-bad stroke-raised' : 'fill-raised stroke-ink/70'}
      />
    </g>
  )
  return (
    <Show
      when={props.event.thread && state.threads[props.event.thread]}
      fallback={
        <g>
          <title>{title()}</title>
          {dot}
        </g>
      }
    >
      <g>
        <a href={href({ kind: 'thread', id: props.event.thread! })} aria-label={title()}>
          <title>{title()}</title>
          {dot}
        </a>
      </g>
    </Show>
  )
}

function Events(props: { agent: AgentKind; lines: LimitLine[] }) {
  const [all, setAll] = createSignal(false)
  const events = createMemo(() =>
    props.lines.flatMap((l) => [...l.hits, ...l.resumes].map((e) => ({ ...e, label: l.label }))).sort((a, b) => b.at - a.at),
  )
  const shown = () => (all() ? events() : events().slice(0, SHOWN_EVENTS))
  return (
    <Show when={events().length}>
      <div class="px-4 py-2.5">
        <ul class="space-y-1">
          <For each={shown()}>
            {(e) => {
              const thread = () => (e.thread ? state.threads[e.thread] : undefined)
              return (
                <li class="flex min-w-0 items-baseline gap-2 text-[12.5px]">
                  <span
                    class="size-2 shrink-0 translate-y-px rounded-full"
                    classList={{ 'bg-bad': e.kind === 'hit', 'border-[1.5px] border-ink/70': e.kind === 'resume' }}
                  />
                  <div class="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
                    <span class="text-ink">{e.kind === 'hit' ? `Hit the ${e.label} limit` : 'Continued after the reset'}</span>
                    <span class="num text-faint">{when(e.at)}</span>
                    <Show
                      when={thread()}
                      fallback={
                        <Show when={e.thread}>
                          <span class="max-w-full truncate text-faint italic">Deleted thread</span>
                        </Show>
                      }
                    >
                      {(t) => (
                        <a
                          href={href({ kind: 'thread', id: t().id })}
                          class="max-w-full min-w-0 basis-full truncate text-mute underline-offset-2 hover:text-ink hover:underline sm:flex-1 sm:basis-0"
                        >
                          {t().title}
                        </a>
                      )}
                    </Show>
                  </div>
                </li>
              )
            }}
          </For>
        </ul>
        <Show when={events().length > SHOWN_EVENTS}>
          <button data-ui="button" type="button" class="mt-1.5 text-[12.5px] text-mute hover:text-ink" onClick={() => setAll(!all())}>
            {all() ? 'Show fewer' : `Show ${events().length - SHOWN_EVENTS} more`}
          </button>
        </Show>
      </div>
    </Show>
  )
}
