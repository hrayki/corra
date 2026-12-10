import { For, Match, Show, Switch, createMemo, createResource, createSignal, type JSX } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import { call } from '../lib/transport'
import { harnessOf, state } from '../lib/state'
import { duration, tokens } from '../lib/format'
import { RANGES, allTokens, cacheHit, costNote, modelName, money } from '../lib/usageStats'
import type { AgentKind } from '../proto/AgentKind'
import type { UsageGroup } from '../proto/UsageGroup'
import type { UsageRange } from '../proto/UsageRange'
import type { UsageReport } from '../proto/UsageReport'
import type { UsageTotals } from '../proto/UsageTotals'
import type { ThreadUsage } from '../proto/ThreadUsage'
import { AgentIcon } from './icons'
import { Card, Section } from './kit'
import { Segmented } from './controls'
import { href } from '../lib/route'
import { prefs } from '../lib/prefs'

const SHOWN_THREADS = 12

export function usageReport(range: UsageRange, thread?: string): Promise<UsageReport> {
  return call({ op: 'usage_stats', range, thread })
}

export const finishedTurns = () =>
  Object.values(state.threads)
    .filter((t) => t.status !== 'running' && t.status !== 'waiting')
    .map((t) => t.id)
    .join()

type View = { kind: 'offline' } | { kind: 'loading' } | { kind: 'failed'; error: string } | { kind: 'ready'; report: UsageReport }

export function UsageStats() {
  const savedRange = prefs.usageRange(
    RANGES.map((r) => r.value),
    '7d',
  )
  const [range, setRangeRaw] = createSignal<UsageRange>(savedRange.get())
  const setRange = (r: UsageRange) => {
    setRangeRaw(r)
    savedRange.set(r)
  }
  const ask = createMemo(() => (state.conn === 'open' ? { range: range(), turns: finishedTurns() } : null))
  const [data] = createResource(ask, (a) => usageReport(a.range))
  const view = (): View => {
    if (state.conn !== 'open') return { kind: 'offline' }
    if (data.state === 'errored') {
      const failed: unknown = data.error
      return { kind: 'failed', error: failed instanceof Error ? failed.message : String(failed) }
    }
    const shown = data.latest
    return shown && shown.range === range() ? { kind: 'ready', report: shown } : { kind: 'loading' }
  }
  const rangeLabel = () => RANGES.find((r) => r.value === range())?.label.toLowerCase() ?? ''
  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-3xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-3 flex items-center gap-2 md:hidden">
          <a
            href={href({ kind: 'home' })}
            aria-label="Back"
            class="-ml-1 flex size-9 items-center justify-center rounded-lg text-mute hover:bg-ink/5"
          >
            <ArrowLeft size={18} />
          </a>
        </div>
        <header class="mb-7 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
          <h1 class="min-w-0 flex-1 basis-40 text-[20px] font-semibold tracking-tight">Usage</h1>
          <Segmented label="Time range" value={range()} options={RANGES} onChange={setRange} />
        </header>
        <Switch>
          <Match when={view().kind === 'offline'}>
            <p class="text-[13.5px] text-mute">Usage comes from the hub. It shows here once the hub is back.</p>
          </Match>
          <Match when={view().kind === 'failed' && (view() as { error: string })}>
            {(v) => <p class="text-[13.5px] text-bad">Couldn't load usage: {v().error}</p>}
          </Match>
          <Match when={view().kind === 'loading'}>
            <div class="h-[132px]" aria-busy="true" />
          </Match>
          <Match when={view().kind === 'ready' && (view() as { report: UsageReport }).report}>
            {(r) => (
              <Show
                when={r().totals.turns > 0}
                fallback={
                  <p class="text-[13.5px] text-mute">
                    {range() === 'all' ? 'No turns have finished yet.' : `No turns finished in the last ${rangeLabel()}.`}
                  </p>
                }
              >
                <Report report={r()} />
              </Show>
            )}
          </Match>
        </Switch>
      </div>
    </div>
  )
}

function Report(props: { report: UsageReport }) {
  const [allThreads, setAllThreads] = createSignal(false)
  const threads = () => (allThreads() ? props.report.threads : props.report.threads.slice(0, SHOWN_THREADS))
  const hidden = () => props.report.threads.length - threads().length
  return (
    <div class="space-y-9">
      <UsageFigures totals={props.report.totals} />
      <Section title="By harness">
        <Breakdown
          groups={props.report.agents}
          name={(k) => harnessOf(k as AgentKind).name}
          icon={(k) => <AgentIcon agent={k as AgentKind} />}
        />
      </Section>
      <Section title="By model">
        <Breakdown groups={props.report.models} name={modelName} />
      </Section>
      <Section title="By project">
        <Breakdown groups={props.report.projects} name={(k) => state.projects[k]?.name ?? 'Deleted project'} />
      </Section>
      <Section
        title="Threads"
        note={props.report.more_threads > 0 ? `${props.report.more_threads} smaller threads aren't listed.` : undefined}
      >
        <Card>
          <For each={threads()}>{(t) => <ThreadRow t={t} />}</For>
          <Show when={hidden() > 0}>
            <button
              type="button"
              class="flex h-10 w-full items-center px-4 text-[13px] text-mute hover:text-ink"
              onClick={() => setAllThreads(true)}
            >
              Show {hidden()} more
            </button>
          </Show>
        </Card>
      </Section>
    </div>
  )
}

export function UsageFigures(props: { totals: UsageTotals; compact?: boolean }) {
  const t = () => props.totals
  const note = () => costNote(t())
  return (
    <div>
      <div class="text-[12.5px] text-mute">API-equivalent cost</div>
      <div
        class="num font-semibold tracking-tight text-ink"
        classList={{ 'text-[40px] leading-[48px]': !props.compact, 'text-[26px] leading-8': !!props.compact }}
      >
        {money(t().cost_usd)}
      </div>
      <p class="mt-0.5 text-[12.5px] text-mute">{note()}</p>
      <dl class="mt-5 grid gap-x-6 gap-y-4" classList={{ 'grid-cols-2 sm:grid-cols-4': !props.compact, 'grid-cols-2': !!props.compact }}>
        <Figure
          label="Tokens"
          value={tokens(allTokens(t()))}
          detail={`${tokens(t().input_tokens)} in · ${tokens(t().output_tokens)} out`}
        />
        <Figure
          label="Cache hits"
          value={cacheHit(t())}
          detail={`${tokens(t().cache_read_tokens)} read · ${tokens(t().cache_write_tokens)} written`}
        />
        <Figure
          label="Turns"
          value={t().turns.toLocaleString()}
          detail={t().compactions === 1 ? '1 compaction' : `${t().compactions.toLocaleString()} compactions`}
        />
        <Figure
          label="Active time"
          value={t().duration_ms > 0 ? duration(t().duration_ms) : '0s'}
          detail={t().turns > 0 && t().duration_ms > 0 ? `${duration(t().duration_ms / t().turns)} a turn` : 'No timed turns'}
        />
      </dl>
    </div>
  )
}

function Figure(props: { label: string; value: string; detail: string }) {
  return (
    <div class="min-w-0">
      <dt class="text-[12px] text-mute">{props.label}</dt>
      <dd class="num mt-0.5 text-[17px] leading-6 font-semibold text-ink">{props.value}</dd>
      <dd class="num truncate text-[11.5px] text-faint" title={props.detail}>
        {props.detail}
      </dd>
    </div>
  )
}

export function Breakdown(props: {
  groups: UsageGroup[]
  name: (key: string) => string
  icon?: (key: string) => JSX.Element
  narrow?: boolean
}) {
  const byCost = () => props.groups.some((g) => g.totals.cost_usd > 0)
  const measure = (t: UsageTotals) => (byCost() ? t.cost_usd : allTokens(t))
  const most = () => Math.max(...props.groups.map((g) => measure(g.totals)), 0)
  return (
    <Card>
      <For each={props.groups}>
        {(g) => (
          <div class="flex flex-wrap items-center gap-x-4 gap-y-1.5 px-4 py-2.5" classList={{ 'sm:flex-nowrap': !props.narrow }}>
            <div class="flex min-w-0 flex-1 items-center gap-2" classList={{ 'sm:w-44 sm:flex-none': !props.narrow }}>
              <Show when={props.icon}>{(icon) => icon()(g.key)}</Show>
              <span class="truncate text-[13.5px] text-ink" title={g.key}>
                {props.name(g.key)}
              </span>
            </div>
            <div class="num flex shrink-0 items-baseline gap-2" classList={{ 'sm:order-last sm:w-36 sm:justify-end': !props.narrow }}>
              <span class="text-[13.5px] font-medium text-ink">{money(g.totals.cost_usd)}</span>
              <span class="text-[12px] text-faint">{tokens(allTokens(g.totals))}</span>
            </div>
            <div class="h-1.5 w-full rounded-full bg-ink/[0.07]" classList={{ 'sm:flex-1': !props.narrow }}>
              <div
                class="h-full rounded-full bg-ink/70"
                style={{ width: `${most() > 0 ? Math.max(1, (measure(g.totals) / most()) * 100) : 0}%` }}
              />
            </div>
          </div>
        )}
      </For>
    </Card>
  )
}

function ThreadRow(props: { t: ThreadUsage }) {
  const thread = () => state.threads[props.t.thread]
  const project = () => state.projects[props.t.project]?.name ?? 'Deleted project'
  const detail = () => {
    const t = props.t.totals
    const turns = t.turns === 1 ? '1 turn' : `${t.turns.toLocaleString()} turns`
    return t.duration_ms ? `${project()} · ${turns} · ${duration(t.duration_ms)} active` : `${project()} · ${turns}`
  }
  const body = () => (
    <>
      <AgentIcon agent={props.t.agent} size={14} title={harnessOf(props.t.agent).name} />
      <div class="min-w-0 flex-1">
        <div class="truncate text-[13.5px]" classList={{ 'text-ink': !!thread(), 'text-faint italic': !thread() }}>
          {thread()?.title ?? 'Deleted thread'}
        </div>
        <div class="num truncate text-[12px] text-mute">{detail()}</div>
      </div>
      <div class="num shrink-0 text-right">
        <div class="text-[13.5px] font-medium text-ink">{money(props.t.totals.cost_usd)}</div>
        <div class="text-[12px] text-faint">{tokens(allTokens(props.t.totals))}</div>
      </div>
    </>
  )
  return (
    <Show when={thread()} fallback={<div class="flex items-center gap-3 px-4 py-2.5">{body()}</div>}>
      <a href={href({ kind: 'thread', id: props.t.thread })} class="flex items-center gap-3 px-4 py-2.5 hover:bg-ink/[0.03]">
        {body()}
      </a>
    </Show>
  )
}
