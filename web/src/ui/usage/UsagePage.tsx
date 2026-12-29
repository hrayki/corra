import { For, Match, Show, Switch, createMemo, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import X from 'lucide-solid/icons/x'
import { harnessOf, hubConnected, state } from '../../lib/state'
import { errorText } from '../../lib/action'
import { createKept } from '../../lib/kept'
import { href } from '../../lib/route'
import { prefs } from '../../lib/prefs'
import { RANGES, allTokens, filtered, modelName, money, toggled, upTo, type FilterKey } from '../../lib/usageStats'
import type { AgentKind } from '../../proto/AgentKind'
import type { UsageFilter } from '../../proto/UsageFilter'
import type { UsageGroup } from '../../proto/UsageGroup'
import type { UsageRange } from '../../proto/UsageRange'
import type { UsageReport } from '../../proto/UsageReport'
import { AgentIcon } from '../icons'
import { Segmented } from '../controls'
import { askUsage, usageOf } from '../../lib/askUsage'
import { AgentCost, Headline, UsageFigures } from './parts'
import { SpendList, projectName } from './SpendList'
import { UsageChart, stepWord, type Measure } from './UsageChart'

const finishedTurns = () =>
  Object.values(state.threads)
    .filter((t) => t.status !== 'running' && t.status !== 'waiting')
    .map((t) => t.id)
    .join()

type View =
  { kind: 'offline' } | { kind: 'loading' } | { kind: 'failed'; error: string } | { kind: 'ready'; report: UsageReport; stale: boolean }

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
  const [filter, setFilter] = createSignal<UsageFilter>({})
  const pick = (key: FilterKey, value: string) => setFilter(toggled(filter(), key, value))
  const data = createKept('usage', () => usageOf(range(), filter()), askUsage, { when: hubConnected, again: finishedTurns })
  const last = createMemo<UsageReport | undefined>((before) => data.value() ?? before)
  const view = (): View => {
    const report = data.value()
    if (report) return { kind: 'ready', report, stale: false }
    if (!hubConnected()) return { kind: 'offline' }
    const error = data.error()
    if (error) return { kind: 'failed', error: errorText(error) }
    const before = last()
    return before ? { kind: 'ready', report: before, stale: true } : { kind: 'loading' }
  }
  const shownReport = () => {
    const v = view()
    return v.kind === 'ready' ? v.report : undefined
  }
  return (
    <div class="relative min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-5xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <header class="mb-6 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
          <div class="flex min-w-0 flex-1 basis-40 items-center gap-2">
            <a
              href={href({ kind: 'home' })}
              data-nav="back"
              aria-label="Back"
              class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
            >
              <ArrowLeft size={18} />
            </a>
            <h1 class="text-[20px] font-semibold tracking-tight">Usage</h1>
          </div>
          <Segmented label="Time range" fill value={range()} options={RANGES} onChange={setRange} />
        </header>
        <Show when={filtered(filter())}>
          <FilterBar
            filter={filter()}
            models={shownReport()?.models ?? []}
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
                <span class="text-bad">Couldn’t load usage: {v().error}</span>
                <button
                  data-ui="button"
                  type="button"
                  class="font-medium text-ink underline underline-offset-2"
                  onClick={() => void data.ask()}
                >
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
    <div aria-busy="true" aria-label="Loading usage" class="space-y-10">
      <div class="space-y-6">
        <div class="grid grid-cols-1 gap-x-6 gap-y-5 sm:grid-cols-2">
          <div class="h-[106px] w-64 max-w-full rounded-lg bg-ink/[0.05] sm:h-[88px]" />
          <div class="h-[72px] w-64 max-w-full rounded-lg bg-ink/[0.05] sm:h-[88px]" />
        </div>
        <div class="grid grid-cols-2 gap-x-6 gap-y-4 sm:grid-cols-4">
          <For each={[1, 2, 3, 4]}>{() => <div class="h-[61px] w-28 rounded-lg bg-ink/[0.05]" />}</For>
        </div>
      </div>
      <div class="h-[271px] rounded-xl bg-ink/[0.04]" />
      <div class="h-[281px] rounded-xl bg-ink/[0.04]" />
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
            class="relative tap flex h-7 items-center gap-1.5 rounded-full bg-ink/[0.06] pr-2 pl-3 font-medium text-ink hover:bg-ink/[0.1]"
            aria-label={`Remove ${c.label} from the filter`}
            onClick={() => props.onRemove(c.key)}
          >
            <Show when={c.agent}>{(a) => <AgentIcon agent={a()} size={13} />}</Show>
            {c.label}
            <X size={13} class="text-mute" />
          </button>
        )}
      </For>
      <button data-ui="button" type="button" class="relative tap h-7 px-1.5 text-mute hover:text-ink" onClick={() => props.onClear()}>
        Clear filter
      </button>
    </div>
  )
}

function Report(props: { report: UsageReport; range: UsageRange; filter: UsageFilter; pick: (key: FilterKey, value: string) => void }) {
  const [measure, setMeasure] = createSignal<Measure>('cost')
  const r = createMemo((): UsageReport => {
    const only = props.filter.project
    if (!only) return props.report
    const here = <T extends { project?: string }>(all: T[] | undefined) => all?.filter((x) => x.project === only)
    return { ...props.report, machines: here(props.report.machines), exa: here(props.report.exa) }
  })
  const hasAgent = () => r().totals.turns > 0 || allTokens(r().totals) > 0
  const hasMachines = () => !props.filter.agent && !props.filter.model && ((r().machines?.length ?? 0) > 0 || (r().exa?.length ?? 0) > 0)
  const rangeWords = () =>
    props.range === 'all' ? 'yet' : `in the last ${RANGES.find((x) => x.value === props.range)?.label.toLowerCase()}`
  return (
    <Show
      when={hasAgent() || hasMachines()}
      fallback={
        <p class="text-[13.5px] text-mute">
          {filtered(props.filter) ? `Nothing matches this filter ${rangeWords()}.` : `No turns have finished ${rangeWords()}.`}
        </p>
      }
    >
      <div class="space-y-10">
        <div class="space-y-6">
          <div class="grid grid-cols-1 gap-x-6 gap-y-5 sm:grid-cols-2">
            <Show when={hasAgent()}>
              <AgentCost totals={r().totals} by={props.filter.agent ? harnessOf(props.filter.agent).name : undefined} />
            </Show>
            <Show when={hasMachines()}>
              <MachineCost report={r()} />
            </Show>
          </div>
          <Show when={hasAgent()}>
            <UsageFigures totals={r().totals} />
          </Show>
        </div>
        <Show when={hasAgent()}>
          <section>
            <div class="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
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
          </section>
        </Show>
        <SpendList
          report={r()}
          everywhere={props.report}
          filter={props.filter}
          agents={hasAgent()}
          machines={hasMachines()}
          pick={props.pick}
        />
      </div>
    </Show>
  )
}

function MachineCost(props: { report: UsageReport }) {
  const machines = () => props.report.machines ?? []
  const sum = (all: { usd: number }[]) => all.reduce((n, x) => n + x.usd, 0)
  const exa = () => sum(props.report.exa ?? [])
  const atMost = () => machines().some((m) => m.at_most && m.usd > 0)
  const note = () => {
    const shown = machines().filter((m) => m.usd > 0 || m.billed)
    const billers = [...new Set(shown.filter((m) => m.billed).map((m) => m.provider_label))].join(' and ')
    const all = shown.length > 0 && shown.every((m) => m.billed && !m.at_most) && !exa()
    const spent = exa() > 0 && `${money(sum(machines()))} machines, ${money(exa())} Exa searches`
    if (!billers) return spent ? `${spent}, at list prices.` : 'At list prices.'
    const source = all ? `As ${billers} billed it.` : `${billers} as billed, the rest at list prices.`
    return spent ? `${spent}. ${source}` : source
  }
  return (
    <Headline
      label={exa() > 0 ? 'Machines and searches' : 'Machines'}
      value={upTo(sum(machines()) + exa(), atMost())}
      size="second"
      note={note()}
    />
  )
}
