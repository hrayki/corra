import { For, Show, createMemo, createSignal } from 'solid-js'
import { tokens } from '../../lib/format'
import { harnessOf, state } from '../../lib/state'
import { byHarnessOrder } from '../../lib/harness'
import { allTokens, cost, isAgent, money, moneyAxis, priceText, seriesColor, ticks } from '../../lib/usageStats'
import type { AgentKind } from '../../proto/AgentKind'
import type { HarnessInfo } from '../../proto/HarnessInfo'
import type { UsageBucket } from '../../proto/UsageBucket'
import type { UsageStep } from '../../proto/UsageStep'
import type { UsageTotals } from '../../proto/UsageTotals'
import { width } from './parts'

export type Measure = 'cost' | 'tokens'

const HEIGHT = 196
const TOP = 8
const AXIS = 22
const GAP = 2

type Part = { agent: AgentKind; solid: number; tint: number; totals: UsageTotals }

function partsOf(b: UsageBucket, measure: Measure, harnesses: HarnessInfo[]): Part[] {
  const order = byHarnessOrder(harnesses)
  return b.agents
    .flatMap((g) =>
      isAgent(g.key)
        ? [
            {
              agent: g.key,
              solid: measure === 'cost' ? g.totals.reported_usd : allTokens(g.totals),
              tint: measure === 'cost' ? g.totals.estimated_usd : 0,
              totals: g.totals,
            },
          ]
        : [],
    )
    .sort((a, b) => order(a.agent, b.agent))
}

function sum(b: UsageBucket, pick: (t: UsageTotals) => number) {
  return b.agents.reduce((n, g) => n + pick(g.totals), 0)
}

export function bucketLabel(b: UsageBucket, step: UsageStep, long = false): string {
  const d = new Date(b.start)
  switch (step) {
    case 'hour':
      return long
        ? `${d.toLocaleDateString([], { weekday: 'short', month: 'short', day: 'numeric' })}, ${d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`
        : d.toLocaleTimeString([], { hour: 'numeric' })
    case 'day':
      return d.toLocaleDateString([], long ? { weekday: 'short', month: 'short', day: 'numeric' } : { month: 'short', day: 'numeric' })
    case 'week':
      return long
        ? `Week of ${d.toLocaleDateString([], { month: 'short', day: 'numeric', year: 'numeric' })}`
        : d.toLocaleDateString([], { month: 'short', day: 'numeric' })
    case 'month':
      return d.toLocaleDateString([], long ? { month: 'long', year: 'numeric' } : { month: 'short', year: '2-digit' })
  }
}

export const stepWord = (step: UsageStep) => ({ hour: 'hour', day: 'day', week: 'week', month: 'month' })[step]

export function UsageChart(props: { buckets: UsageBucket[]; step: UsageStep; measure: Measure; onPick: (agent: AgentKind) => void }) {
  let box: HTMLDivElement | undefined
  const w = width(() => box)
  const [active, setActive] = createSignal<number>()
  const value = (b: UsageBucket) => (props.measure === 'cost' ? sum(b, cost) : sum(b, allTokens))
  const scale = createMemo(() => ticks(Math.max(0, ...props.buckets.map(value))))
  const top = createMemo(() => scale().at(-1) ?? 1)
  const format = createMemo(() => (props.measure === 'cost' ? moneyAxis(scale()) : tokens))
  const left = createMemo(() => Math.max(28, ...scale().map((t) => format()(t).length * 6.4 + 8)))
  const plotW = createMemo(() => Math.max(0, w() - left()))
  const plotH = HEIGHT - TOP - AXIS
  const band = createMemo(() => plotW() / Math.max(1, props.buckets.length))
  const barW = createMemo(() => Math.max(2, Math.min(24, band() * 0.62)))
  const y = (v: number) => TOP + plotH - (v / top()) * plotH
  const labelEvery = createMemo(() => Math.max(1, Math.ceil(props.buckets.length / Math.max(1, Math.floor(plotW() / 72)))))
  const agents = createMemo(() =>
    [...new Set(props.buckets.flatMap((b) => b.agents.map((g) => g.key)))].filter(isAgent).sort(byHarnessOrder(state.harnesses)),
  )
  const anyTint = createMemo(() => props.measure === 'cost' && props.buckets.some((b) => b.agents.some((g) => g.totals.estimated_usd > 0)))
  const pointAt = (e: PointerEvent) => {
    if (!box) return
    const x = e.clientX - box.getBoundingClientRect().left - left()
    const i = Math.floor(x / band())
    setActive(i >= 0 && i < props.buckets.length ? i : undefined)
  }
  return (
    <div>
      <div class="mb-3 flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[12.5px] text-mute">
        <For each={agents()}>
          {(a) => (
            <button
              data-ui="button"
              type="button"
              class="-mx-1 flex items-center gap-1.5 rounded-sm px-1 hover:bg-ink/5 hover:text-ink"
              title={`Show only ${harnessOf(a).name}`}
              onClick={() => props.onPick(a)}
            >
              <span class="size-2.5 rounded-[calc(3px_*_var(--round))]" style={{ background: seriesColor(a) }} />
              {harnessOf(a).name}
            </button>
          )}
        </For>
        <Show when={anyTint()}>
          <span class="flex items-center gap-1.5">
            <span class="size-2.5 rounded-[calc(3px_*_var(--round))] bg-ink/25" />
            Faded: estimated from list prices
          </span>
        </Show>
      </div>
      <div
        ref={box}
        class="relative touch-pan-y select-none"
        style={{ height: `${HEIGHT}px` }}
        onPointerMove={pointAt}
        onPointerDown={pointAt}
        onPointerLeave={(e) => e.pointerType === 'mouse' && setActive(undefined)}
        aria-hidden="true"
      >
        <Show when={w() > 0}>
          <svg width={w()} height={HEIGHT} class="absolute inset-0 overflow-visible">
            <For each={scale()}>
              {(t) => (
                <>
                  <line
                    x1={left()}
                    x2={w()}
                    y1={y(t)}
                    y2={y(t)}
                    class={t === 0 ? 'stroke-ink/25' : 'stroke-ink/[0.08]'}
                    stroke-width="1"
                    shape-rendering="crispEdges"
                  />
                  <text x={left() - 8} y={y(t)} dy="0.32em" text-anchor="end" class="num fill-faint text-[11px]">
                    {format()(t)}
                  </text>
                </>
              )}
            </For>
            <Show when={active() !== undefined}>
              <rect x={left() + active()! * band()} y={TOP} width={band()} height={plotH} class="fill-ink/[0.04]" />
            </Show>
            <For each={props.buckets}>
              {(b, i) => {
                const x = () => left() + i() * band() + (band() - barW()) / 2
                const segments = () => {
                  const out: { y: number; h: number; color: string; tint: boolean; top: boolean }[] = []
                  let base = 0
                  const parts = partsOf(b, props.measure, state.harnesses).filter((p) => p.solid + p.tint > 0)
                  parts.forEach((p, n) => {
                    const gap = n > 0 ? GAP : 0
                    const y0 = y(base) - gap
                    const yMid = y(base + p.solid)
                    const y1 = y(base + p.solid + p.tint)
                    const last = n === parts.length - 1
                    if (p.solid > 0)
                      out.push({ y: yMid, h: Math.max(0, y0 - yMid), color: seriesColor(p.agent), tint: false, top: last && p.tint === 0 })
                    if (p.tint > 0)
                      out.push({ y: y1, h: Math.max(0, Math.min(y0, yMid) - y1), color: seriesColor(p.agent), tint: true, top: last })
                    base += p.solid + p.tint
                  })
                  return out.filter((s) => s.h > 0)
                }
                return (
                  <For each={segments()}>
                    {(s) => {
                      const r = () => (s.top ? Math.min(4, s.h, barW() / 2) : 0)
                      return (
                        <path
                          d={`M${x()},${s.y + s.h}V${s.y + r()}q0,${-r()} ${r()},${-r()}H${x() + barW() - r()}q${r()},0 ${r()},${r()}V${s.y + s.h}Z`}
                          fill={s.color}
                          fill-opacity={s.tint ? 0.42 : 1}
                        />
                      )
                    }}
                  </For>
                )
              }}
            </For>
            <For each={props.buckets}>
              {(b, i) => (
                <Show when={i() % labelEvery() === 0}>
                  <text
                    x={left() + i() * band() + band() / 2}
                    y={HEIGHT - 6}
                    text-anchor={i() === 0 && band() < 40 ? 'start' : 'middle'}
                    class="num fill-faint text-[11px]"
                  >
                    {bucketLabel(b, props.step)}
                  </text>
                </Show>
              )}
            </For>
          </svg>
          <Show when={active() !== undefined && props.buckets[active()!]}>
            {(b) => (
              <Tip
                bucket={b()}
                step={props.step}
                measure={props.measure}
                x={left() + (active()! + 0.5) * band()}
                reach={band() / 2 + 8}
                width={w()}
              />
            )}
          </Show>
        </Show>
      </div>
      <table class="sr-only">
        <caption>
          {props.measure === 'cost' ? 'Cost' : 'Tokens'} per {stepWord(props.step)}, by agent
        </caption>
        <thead>
          <tr>
            <th scope="col">{stepWord(props.step)}</th>
            <For each={agents()}>{(a) => <th scope="col">{harnessOf(a).name}</th>}</For>
          </tr>
        </thead>
        <tbody>
          <For each={props.buckets}>
            {(b) => (
              <tr>
                <th scope="row">{bucketLabel(b, props.step, true)}</th>
                <For each={agents()}>
                  {(a) => {
                    const g = b.agents.find((x) => x.key === a)
                    return <td>{g ? (props.measure === 'cost' ? priceText(g.totals) : tokens(allTokens(g.totals))) : '—'}</td>
                  }}
                </For>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </div>
  )
}

function Tip(props: { bucket: UsageBucket; step: UsageStep; measure: Measure; x: number; reach: number; width: number }) {
  const W = 224
  const parts = () => partsOf(props.bucket, props.measure, state.harnesses).filter((p) => allTokens(p.totals) > 0)
  const unpriced = () => sum(props.bucket, (t) => t.unpriced_tokens)
  const turns = () => sum(props.bucket, (t) => t.turns)
  const total = () => (props.measure === 'cost' ? money(sum(props.bucket, cost)) : tokens(sum(props.bucket, allTokens)))
  const leftPx = () => {
    const right = props.x + props.reach
    if (right + W <= props.width) return right
    const before = props.x - props.reach - W
    return before >= 0 ? before : Math.max(0, Math.min(props.width - W, props.x - W / 2))
  }
  return (
    <div
      class="pointer-events-none absolute z-10 rounded-lg border border-line bg-raised px-3 py-2.5 text-[12.5px] shadow-[var(--shadow)]"
      style={{ left: `${leftPx()}px`, top: `${TOP}px`, width: `${W}px` }}
    >
      <div class="text-mute">{bucketLabel(props.bucket, props.step, true)}</div>
      <div class="num mt-0.5 text-[15px] font-semibold text-ink">{parts().length ? total() : 'Nothing'}</div>
      <For each={parts()}>
        {(p) => (
          <div class="mt-1 flex items-center gap-2">
            <span class="h-0.5 w-2.5 shrink-0 rounded-full" style={{ background: seriesColor(p.agent) }} />
            <span class="min-w-0 flex-1 truncate text-mute">{harnessOf(p.agent).name}</span>
            <span class="num text-ink">{props.measure === 'cost' ? priceText(p.totals) : tokens(allTokens(p.totals))}</span>
          </div>
        )}
      </For>
      <Show when={parts().length}>
        <div class="num mt-1.5 text-[11.5px] text-faint">
          {turns() === 1 ? '1 turn' : `${turns().toLocaleString('en-US')} turns`}
          {props.measure === 'cost' && unpriced() > 0 ? ` · ${tokens(unpriced())} tokens with no price` : ''}
        </div>
      </Show>
    </div>
  )
}
