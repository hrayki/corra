import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import X from 'lucide-solid/icons/x'
import { hubOrigin } from '../../lib/auth'
import { cacheScope, loadCachedUsageReport, peekUsageReport, rememberUsageReport } from '../../lib/cache'
import { harnessOf, hubConnected, state } from '../../lib/state'
import { refreshUsage } from '../../lib/hub'
import { duration, tokens } from '../../lib/format'
import { href } from '../../lib/route'
import { prefs } from '../../lib/prefs'
import { RANGES, allTokens, filtered, isAgent, modelName, money, perTurn, toggled, type FilterKey } from '../../lib/usageStats'
import type { AgentKind } from '../../proto/AgentKind'
import type { UsageFilter } from '../../proto/UsageFilter'
import type { UsageGroup } from '../../proto/UsageGroup'
import type { UsageRange } from '../../proto/UsageRange'
import type { UsageReport } from '../../proto/UsageReport'
import type { ThreadUsage } from '../../proto/ThreadUsage'
import { AgentIcon } from '../icons'
import { Section } from '../kit'
import { Segmented } from '../controls'
import { Breakdown, Price, UsageFigures, usageReport } from './parts'
import { CorraSpend } from './CorraSpend'
import { UsageChart, stepWord, type Measure } from './UsageChart'
import { LimitHistory } from './LimitHistory'

const SHOWN_THREADS = 10

const finishedTurns = () =>
  Object.values(state.threads)
    .filter((t) => t.status !== 'running' && t.status !== 'waiting')
    .map((t) => t.id)
    .join()

type View =
  { kind: 'offline' } | { kind: 'loading' } | { kind: 'failed'; error: string } | { kind: 'ready'; report: UsageReport; stale: boolean }

const projectName = (id: string) => state.projects[id]?.name ?? 'Deleted project'
const agentName = (key: string) => (isAgent(key) ? harnessOf(key).name : key)

export function UsagePage() {
  const savedRange = prefs.usageRange(
    RANGES.map((r) => r.value),
    '7d',
  )
  const [range, setRangeRaw] = createSignal<UsageRange>(savedRange.get())
  const setRange = (r: UsageRange) => {
    setRangeRaw(r)
    savedRange.set(r)
  }
  onMount(() => void refreshUsage().catch((e) => console.warn("couldn't refresh the usage limits", e)))
  const [filter, setFilter] = createSignal<UsageFilter>({})
  const pick = (key: FilterKey, value: string) => setFilter(toggled(filter(), key, value))
  const ask = createMemo(() => (hubConnected() ? { range: range(), filter: filter(), turns: finishedTurns() } : null))
  const scope = () => cacheScope(hubOrigin())
  const [report, setReport] = createSignal<UsageReport | undefined>(peekUsageReport(scope(), range(), filter()))
  const [failed, setFailed] = createSignal<string | undefined>()
  let latestRequest = 0
  onCleanup(() => {
    latestRequest++
  })
  const load = async (r: UsageRange, f: UsageFilter) => {
    const id = ++latestRequest
    let settled = false
    setFailed(undefined)
    const cached = peekUsageReport(scope(), r, f)
    if (cached) setReport(cached)
    else {
      void loadCachedUsageReport(scope(), r, f)
        .then((disk) => {
          if (disk && id === latestRequest && !settled) setReport(disk)
        })
        .catch((e) => console.warn("couldn't read the cached usage report", e))
    }
    try {
      const next = await usageReport(r, f)
      if (id !== latestRequest) return
      settled = true
      rememberUsageReport(scope(), r, f, next)
      setReport(next)
    } catch (e) {
      if (id !== latestRequest) return
      settled = true
      setFailed(e instanceof Error ? e.message : String(e))
    }
  }
  createEffect(() => {
    const a = ask()
    if (a) void load(a.range, a.filter)
  })
  const retry = () => {
    const a = ask()
    if (a) void load(a.range, a.filter)
  }
  const view = (): View => {
    if (!hubConnected()) return { kind: 'offline' }
    const error = failed()
    if (error !== undefined) return { kind: 'failed', error }
    const shown = report()
    if (!shown) return { kind: 'loading' }
    const f = filter()
    const current =
      shown.range === range() && shown.filter.agent === f.agent && shown.filter.model === f.model && shown.filter.project === f.project
    return { kind: 'ready', report: shown, stale: !current }
  }
  return (
    <div class="relative min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-5xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <header class="mb-6 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
          <div class="flex min-w-0 flex-1 basis-40 items-center gap-2">
            <a
              href={href({ kind: 'home' })}
              aria-label="Back"
              class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
            >
              <ArrowLeft size={18} />
            </a>
            <h1 class="text-[20px] font-semibold tracking-tight">Usage</h1>
          </div>
          <Segmented label="Time range" value={range()} options={RANGES} onChange={setRange} />
        </header>
        <Show when={filtered(filter())}>
          <FilterBar
            filter={filter()}
            models={report()?.models ?? []}
            onRemove={(k) => setFilter(toggled(filter(), k, filter()[k] ?? ''))}
            onClear={() => setFilter({})}
          />
        </Show>
        <Switch>
          <Match when={view().kind === 'offline'}>
            <p class="text-[13.5px] text-mute">Usage comes from the hub. It shows here once the hub is back.</p>
          </Match>
          <Match when={view().kind === 'failed' && (view() as { error: string })}>
            {(v) => (
              <div class="flex flex-wrap items-center gap-x-3 gap-y-2 text-[13.5px]">
                <span class="text-bad">Couldn't load usage: {v().error}</span>
                <button data-ui="button" type="button" class="font-medium text-ink underline underline-offset-2" onClick={() => retry()}>
                  Try again
                </button>
              </div>
            )}
          </Match>
          <Match when={view().kind === 'loading'}>
            <Skeleton />
          </Match>
          <Match when={view().kind === 'ready' && (view() as { report: UsageReport; stale: boolean })}>
            {(v) => (
              <div class="transition-opacity duration-150" classList={{ 'opacity-55': v().stale }} aria-busy={v().stale}>
                <Report report={v().report} range={v().report.range} filter={v().report.filter} pick={pick} />
              </div>
            )}
          </Match>
        </Switch>
      </div>
    </div>
  )
}

function Skeleton() {
  return (
    <div aria-busy="true" aria-label="Loading usage" class="space-y-9">
      <div>
        <div class="h-[18px] w-32 rounded-sm bg-ink/[0.05]" />
        <div class="mt-1 h-12 w-44 rounded-lg bg-ink/[0.06]" />
        <div class="mt-2 h-4 w-72 max-w-full rounded-sm bg-ink/[0.05]" />
        <div class="mt-5 h-[60px] rounded-lg bg-ink/[0.04]" />
      </div>
      <div class="h-[250px] rounded-xl bg-ink/[0.04]" />
    </div>
  )
}

function FilterBar(props: { filter: UsageFilter; models: UsageGroup[]; onRemove: (key: FilterKey) => void; onClear: () => void }) {
  const chips = () => {
    const f = props.filter
    const out: { key: FilterKey; label: string; agent?: AgentKind }[] = []
    if (f.agent) out.push({ key: 'agent', label: harnessOf(f.agent).name, agent: f.agent })
    if (f.model) out.push({ key: 'model', label: modelName(props.models.find((m) => m.key === f.model) ?? { key: f.model }) })
    if (f.project) out.push({ key: 'project', label: projectName(f.project) })
    return out
  }
  return (
    <div class="mb-6 flex flex-wrap items-center gap-2 text-[13px]">
      <span class="text-mute">Only</span>
      <For each={chips()}>
        {(c) => (
          <button
            data-ui="button"
            type="button"
            class="flex h-7 items-center gap-1.5 rounded-full bg-ink/[0.06] pr-2 pl-3 font-medium text-ink hover:bg-ink/[0.1]"
            aria-label={`Remove ${c.label} from the filter`}
            onClick={() => props.onRemove(c.key)}
          >
            <Show when={c.agent}>{(a) => <AgentIcon agent={a()} size={13} />}</Show>
            {c.label}
            <X size={13} class="text-mute" />
          </button>
        )}
      </For>
      <button data-ui="button" type="button" class="h-7 px-1.5 text-mute hover:text-ink" onClick={() => props.onClear()}>
        Clear filter
      </button>
    </div>
  )
}

function Report(props: { report: UsageReport; range: UsageRange; filter: UsageFilter; pick: (key: FilterKey, value: string) => void }) {
  const [measure, setMeasure] = createSignal<Measure>('cost')
  const r = () => props.report
  const hasAgent = () => r().totals.turns > 0 || allTokens(r().totals) > 0
  const hasCorra = () => (r().machines?.length ?? 0) > 0 || (r().exa?.length ?? 0) > 0
  const empty = () => !hasAgent() && !hasCorra()
  const rangeWords = () =>
    props.range === 'all' ? 'yet' : `in the last ${RANGES.find((x) => x.value === props.range)?.label.toLowerCase()}`
  return (
    <div class="space-y-10">
      <Show
        when={!empty()}
        fallback={
          <p class="text-[13.5px] text-mute">
            {filtered(props.filter) ? `Nothing matches this filter ${rangeWords()}.` : `No turns have finished ${rangeWords()}.`}
          </p>
        }
      >
        <Show when={hasAgent()}>
          <UsageFigures totals={r().totals} by={props.filter.agent ? harnessOf(props.filter.agent).name : undefined} />
          <section>
            <div class="mb-2.5 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-1">
              <h2 class="text-[13.5px] font-semibold">
                {measure() === 'cost' ? 'Cost' : 'Tokens'} per {stepWord(r().step)}
              </h2>
              <Segmented
                label="Measure"
                value={measure()}
                options={[
                  { value: 'cost', label: 'Cost' },
                  { value: 'tokens', label: 'Tokens' },
                ]}
                onChange={setMeasure}
              />
            </div>
            <UsageChart buckets={r().buckets} step={r().step} measure={measure()} onPick={(a) => props.pick('agent', a)} />
            <Show when={measure() === 'cost' && r().totals.unpriced_tokens > 0}>
              <p class="mt-2 px-1 text-[12.5px] text-mute">
                {tokens(r().totals.unpriced_tokens)} tokens from models with no known price aren't in these bars; switch to Tokens to see
                them.
              </p>
            </Show>
          </section>
        </Show>
        <Show when={hasCorra()}>
          <CorraSpend report={r()} />
        </Show>
      </Show>
      <Show when={r().limits.length > 0 && r().since !== undefined}>
        <Section title="Usage limits">
          <LimitHistory limits={r().limits} since={r().since!} until={r().until} thinned={r().limits_thinned} />
        </Section>
      </Show>
      <Show when={hasAgent()}>
        <div class="grid grid-cols-1 gap-x-6 gap-y-10 lg:grid-cols-3">
          <Section title="By agent">
            <Breakdown
              groups={r().agents}
              name={(g) => agentName(g.key)}
              icon={(k) => (isAgent(k) ? <AgentIcon agent={k} /> : undefined)}
              detail={(g) => {
                const t = perTurn(g.totals)
                const turns = g.totals.turns === 1 ? '1 turn' : `${g.totals.turns.toLocaleString('en-US')} turns`
                const each = [t.ms !== undefined && duration(t.ms), t.usd !== undefined && money(t.usd)].filter(Boolean).join(' and ')
                return each ? `${turns} · ${each} a turn` : turns
              }}
              picked={props.filter.agent}
              onPick={(k) => props.pick('agent', k)}
              pickLabel="Show only this agent"
            />
          </Section>
          <Section title="By model">
            <Breakdown
              groups={r().models}
              name={modelName}
              picked={props.filter.model}
              onPick={(k) => props.pick('model', k)}
              pickLabel="Show only this model"
            />
          </Section>
          <Section title="By project">
            <Breakdown
              groups={r().projects}
              name={(g) => projectName(g.key)}
              picked={props.filter.project}
              onPick={(k) => props.pick('project', k)}
              pickLabel="Show only this project"
            />
          </Section>
        </div>
        <Threads report={r()} />
      </Show>
    </div>
  )
}

function Threads(props: { report: UsageReport }) {
  const [all, setAll] = createSignal(false)
  const shown = () => (all() ? props.report.threads : props.report.threads.slice(0, SHOWN_THREADS))
  const hidden = () => props.report.threads.length - shown().length
  return (
    <Section
      title="Most expensive threads"
      note={
        props.report.more_threads > 0 && all()
          ? `${props.report.more_threads.toLocaleString('en-US')} cheaper threads aren't listed.`
          : undefined
      }
    >
      <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
        <For each={shown()}>{(t) => <ThreadRow t={t} />}</For>
        <Show when={hidden() > 0}>
          <button
            data-ui="button"
            type="button"
            class="flex h-10 w-full items-center px-4 text-[13px] text-mute hover:bg-ink/[0.03] hover:text-ink"
            onClick={() => setAll(true)}
          >
            Show {hidden()} more
          </button>
        </Show>
      </div>
    </Section>
  )
}

function ThreadRow(props: { t: ThreadUsage }) {
  const thread = () => state.threads[props.t.thread]
  const detail = () => {
    const t = props.t.totals
    const turn = perTurn(t)
    const turns = t.turns === 1 ? '1 turn' : `${t.turns.toLocaleString('en-US')} turns`
    return [projectName(props.t.project), turns, turn.ms !== undefined && `${duration(turn.ms)} a turn`].filter(Boolean).join(' · ')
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
      <div class="shrink-0 text-right">
        <Price totals={props.t.totals} class="block text-[13.5px] font-medium text-ink" />
        <div class="num text-[12px] text-faint">{tokens(allTokens(props.t.totals))}</div>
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
