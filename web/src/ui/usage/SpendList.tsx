import { For, Show, createSignal, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { duration, tokens } from '../../lib/format'
import { prefs } from '../../lib/prefs'
import { href } from '../../lib/route'
import { harnessOf, state } from '../../lib/state'
import {
  allTokens,
  amountText,
  byMachine,
  cost,
  foldSmall,
  isAgent,
  modelName,
  money,
  perTurn,
  priceDetail,
  seriesColor,
  sumTotals,
  upTo,
  withDeletedTogether,
  type FilterKey,
  type MachineTotal,
} from '../../lib/usageStats'
import type { ThreadUsage } from '../../proto/ThreadUsage'
import type { UsageFilter } from '../../proto/UsageFilter'
import type { UsageGroup } from '../../proto/UsageGroup'
import type { UsageReport } from '../../proto/UsageReport'
import type { UsageTotals } from '../../proto/UsageTotals'
import { Segmented } from '../controls'
import { AgentIcon } from '../icons'
import { machineTitle, projectLabel } from '../../lib/machines'
import { Bar } from './parts'

const MOST_THREADS = 10
const VIEWS = ['agents', 'models', 'projects', 'threads', 'machines'] as const
type ViewName = (typeof VIEWS)[number]
const LABELS: Record<ViewName, string> = {
  agents: 'Agents',
  models: 'Models',
  projects: 'Projects',
  threads: 'Threads',
  machines: 'Machines',
}

type Row = {
  key: string
  name: string
  hint?: string
  detail?: string
  gone?: boolean
  icon?: JSX.Element
  color?: string
  size: number
  machines?: { usd: number; text: string }
  amount: string
  amountDetail?: string
  tokens?: string
  link?: string
  pick?: FilterKey
}

type List = {
  rows: Row[]
  most?: number
  unlisted?: { count: number; size: number }
  rest: (rows: Row[], unlisted: number) => string
  note?: string
}

export const projectName = (id: string) => (state.projects[id] && projectLabel(id)) ?? 'Deleted project'
const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`

function usageRow(key: string, name: string, t: UsageTotals, byCost: boolean): Row {
  return {
    key,
    name,
    detail: t.turns > 0 ? count(t.turns, 'turn') : undefined,
    size: byCost ? cost(t) : allTokens(t),
    amount: amountText(t),
    amountDetail: priceDetail(t) || undefined,
    tokens: tokens(allTokens(t)),
  }
}

function agentRow(g: UsageGroup, byCost: boolean): Row {
  const each = perTurn(g.totals)
  const parts = [each.ms !== undefined && duration(each.ms), each.usd !== undefined && money(each.usd)].filter(Boolean)
  const row = usageRow(g.key, isAgent(g.key) ? harnessOf(g.key).name : g.key, g.totals, byCost)
  return {
    ...row,
    detail: row.detail && parts.length ? `${row.detail} · ${parts.join(' and ')} a turn` : row.detail,
    icon: isAgent(g.key) ? <AgentIcon agent={g.key} /> : undefined,
    color: isAgent(g.key) ? seriesColor(g.key) : undefined,
    pick: 'agent',
  }
}

function threadRow(t: ThreadUsage, byCost: boolean): Row {
  const thread = state.threads[t.thread]
  const each = perTurn(t.totals).ms
  const row = usageRow(t.thread, thread?.title ?? 'Deleted thread', t.totals, byCost)
  return {
    ...row,
    detail: [projectName(t.project), row.detail, each !== undefined && `${duration(each)} a turn`].filter(Boolean).join(' · '),
    gone: !thread,
    icon: <AgentIcon agent={t.agent} title={harnessOf(t.agent).name} />,
    link: thread ? href({ kind: 'thread', id: t.thread }) : undefined,
  }
}

function machineRow(m: MachineTotal): Row {
  const made = `${m.provider_label} ${m.sizes.join(' and ')}`
  const live = state.machines[m.machine]
  const hours = Math.round(m.awake_ms / 3_600_000)
  const parts = [made, `awake ${hours > 0 ? `${hours}h` : duration(m.awake_ms)}`]
  return {
    key: m.machine,
    name: live ? machineTitle(live) : m.project ? projectName(m.project) : m.name,
    hint: m.name,
    detail: parts.join(' · '),
    size: m.usd,
    amount: upTo(m.usd, m.at_most),
  }
}

type Beside = { usd: number; at_most: boolean }

const together = (a: Beside | undefined, b: Beside | undefined): Beside | undefined =>
  a && b ? { usd: a.usd + b.usd, at_most: a.at_most || b.at_most } : (a ?? b)

function projectMachines(r: UsageReport): Map<string, Beside> {
  const out = new Map<string, Beside>()
  for (const m of r.machines ?? [])
    if (m.project) out.set(m.project, together(out.get(m.project), { usd: m.usd, at_most: m.at_most && m.usd > 0 })!)
  return out
}

function searchRow(report: UsageReport): Row[] {
  const exa = report.exa ?? []
  if (!exa.length) return []
  const sum = (pick: (e: (typeof exa)[number]) => number) => exa.reduce((n, e) => n + pick(e), 0)
  const calls = [
    [sum((e) => e.searches), 'search', 'searches'],
    [sum((e) => e.fetches), 'fetch', 'fetches'],
  ] as const
  return [
    {
      key: 'exa',
      name: 'Exa web search',
      detail: calls
        .filter(([n]) => n > 0)
        .map(([n, one, many]) => count(n, one, many))
        .join(' · '),
      size: sum((e) => e.usd),
      amount: money(sum((e) => e.usd)),
    },
  ]
}

function listOf(view: ViewName, r: UsageReport): List {
  const byCost = cost(r.totals) > 0
  const others = (rows: Row[]) => (byCost ? money(rows.reduce((n, x) => n + x.size, 0)) : tokens(rows.reduce((n, x) => n + x.size, 0)))
  switch (view) {
    case 'agents':
      return { rows: r.agents.map((g) => agentRow(g, byCost)), rest: others }
    case 'models':
      return {
        rows: r.models.map((g) => ({ ...usageRow(g.key, modelName(g), g.totals, byCost), pick: 'model' as const })),
        rest: others,
      }
    case 'projects': {
      const beside = projectMachines(r)
      const spent = [...beside.values()].some((m) => m.usd > 0)
      const nothing = Object.fromEntries(Object.keys(r.totals).map((key) => [key, 0])) as UsageTotals
      const used = new Set(r.projects.map((g) => g.key))
      const idle = [...beside.keys()].filter((id) => !used.has(id)).map((key): UsageGroup => ({ key, totals: nothing }))
      const all = [...r.projects, ...idle]
      const isHome = (g: UsageGroup) => !!state.projects[g.key]?.trusted
      const homes = all.filter(isHome)
      const { groups, deleted } = withDeletedTogether(
        all.filter((g) => !isHome(g)),
        (id) => !!state.projects[id],
      )
      const row = (key: string, name: string, t: UsageTotals, ids: string[]): Row => {
        const agents = usageRow(key, name, t, byCost || spent)
        if (!spent) return agents
        const m = ids.map((id) => beside.get(id)).reduce(together, undefined)
        return {
          ...agents,
          detail: [agents.detail, allTokens(t) > 0 && `${agents.tokens} tokens`].filter(Boolean).join(' · ') || undefined,
          size: agents.size + (m?.usd ?? 0),
          machines: m && { usd: m.usd, text: `${upTo(m.usd, m.at_most)} machines` },
          amount: cost(t) > 0 || !allTokens(t) ? `${agents.amount} agents` : agents.amount,
          tokens: undefined,
        }
      }
      const rows = groups.map((g): Row => ({
        ...row(g.key, projectName(g.key), g.totals, [g.key]),
        pick: 'project',
        gone: !state.projects[g.key],
      }))
      if (homes.length) {
        const totals = sumTotals(homes.map((g) => g.totals))
        rows.push(
          row(
            'managers',
            'Managers',
            totals,
            homes.map((g) => g.key),
          ),
        )
      }
      if (deleted) {
        const gone = all.map((g) => g.key).filter((id) => !state.projects[id])
        rows.push({ ...row(deleted.key, deleted.name!, deleted.totals, gone), gone: true })
      }
      const rest = (folded: Row[]) => {
        const machines = folded.reduce((n, x) => n + (x.machines?.usd ?? 0), 0)
        const agents = folded.reduce((n, x) => n + x.size, 0) - machines
        if (spent && !machines) return `${money(agents)} agents`
        return machines
          ? `${money(agents)} agents, ${upTo(
              machines,
              [...beside.values()].some((m) => m.at_most),
            )} machines`
          : others(folded)
      }
      return { rows, rest }
    }
    case 'threads': {
      const rows = r.threads.map((t) => threadRow(t, byCost))
      const total = byCost ? cost(r.totals) : allTokens(r.totals)
      const size = Math.max(0, total - rows.reduce((n, x) => n + x.size, 0))
      return {
        rows,
        most: MOST_THREADS,
        unlisted: { count: r.more_threads, size },
        rest: (folded, more) => {
          const sum = folded.reduce((n, x) => n + x.size, more)
          return byCost ? money(sum) : tokens(sum)
        },
      }
    }
    case 'machines': {
      const machines = byMachine(r.machines ?? [])
      const atMost = machines.some((m) => m.at_most && m.usd > 0)
      const loose = new Set(machines.filter((m) => m.at_most).map((m) => m.machine as string))
      return {
        rows: [...machines.map(machineRow), ...searchRow(r)],
        rest: (rows) =>
          upTo(
            rows.reduce((n, x) => n + x.size, 0),
            rows.some((x) => loose.has(x.key)),
          ),
        note: `${machines.some((m) => m.billed) ? 'A bill comes for all machines together, so each one’s share is worked out from its size and time awake. ' : ''}${atMost ? '“Up to” means the provider bills only what a machine uses, so the bill is lower. ' : ''}Paired computers cost nothing and aren’t listed.${state.servers.some((s) => s.rented) ? ' Servers you rent aren’t counted here; their prices are under Settings › Machines.' : ''}`,
      }
    }
  }
}

export function SpendList(props: {
  report: UsageReport
  everywhere: UsageReport
  filter: UsageFilter
  agents: boolean
  machines: boolean
  pick: (key: FilterKey, value: string) => void
}) {
  const saved = prefs.usageList(VIEWS, 'agents')
  const [wanted, setWanted] = createSignal<ViewName>(saved.get())
  const views = () => VIEWS.filter((v) => (v === 'machines' ? props.machines : props.agents))
  const view = () => (views().includes(wanted()) ? wanted() : views()[0])
  const show = (v: ViewName) => {
    setWanted(v)
    saved.set(v)
  }
  return (
    <section>
      <div class="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2.5">
        <h2 class="text-[13.5px] font-semibold">Where it went</h2>
        <Show when={views().length > 1}>
          <Segmented
            label="Show by"
            fill
            value={view()}
            options={views().map((value) => ({ value, label: LABELS[value] }))}
            onChange={show}
          />
        </Show>
      </div>
      <Show when={view()} keyed>
        {(v) => <Rows list={listOf(v, v === 'projects' ? props.everywhere : props.report)} picked={props.filter} pick={props.pick} />}
      </Show>
    </section>
  )
}

function Rows(props: { list: List; picked: UsageFilter; pick: (key: FilterKey, value: string) => void }) {
  const [all, setAll] = createSignal(false)
  const split = () => foldSmall(props.list.rows, (r) => r.size, props.list.most)
  const most = () => Math.max(...props.list.rows.map((r) => r.size), 0)
  const wide = () => props.list.rows.some((r) => !!r.machines)
  const unlisted = () => props.list.unlisted ?? { count: 0, size: 0 }
  const hidden = () => split().folded.length + unlisted().count
  return (
    <>
      <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
        <For each={[...split().shown, ...(all() ? split().folded : [])]}>
          {(r) => <RowView row={r} wide={wide()} most={most()} picked={r.pick ? props.picked[r.pick] : undefined} pick={props.pick} />}
        </For>
        <Show when={split().folded.length > 0}>
          <button
            data-ui="button"
            type="button"
            class="flex h-11 w-full items-center gap-2 px-4 text-[13px] text-mute hover:bg-ink/[0.03] hover:text-ink"
            aria-expanded={all()}
            onClick={() => setAll(!all())}
          >
            {all() ? 'Show fewer' : `${hidden().toLocaleString('en-US')} others`}
            <ChevronDown size={14} class="text-faint" classList={{ 'rotate-180': all() }} />
            <Show when={!all()}>
              <span class="num ml-auto">{props.list.rest(split().folded, unlisted().size)}</span>
            </Show>
          </button>
        </Show>
      </div>
      <Show when={all() && unlisted().count > 0}>
        <p class="mt-2 text-[12.5px] text-mute">{count(unlisted().count, 'cheaper thread')} not listed.</p>
      </Show>
      <Show when={props.list.note}>
        <p class="mt-2 text-[12.5px] text-pretty text-mute">{props.list.note}</p>
      </Show>
    </>
  )
}

function RowView(props: { row: Row; wide: boolean; most: number; picked?: string; pick: (key: FilterKey, value: string) => void }) {
  const r = () => props.row
  const picked = () => props.picked === r().key
  const dim = () => props.picked !== undefined && !picked()
  const body = () => (
    <div
      class="items-center gap-x-6 px-4 py-2.5 sm:grid"
      classList={{
        'grid-cols-[minmax(0,1fr)_32%_96px]': !props.wide,
        'grid-cols-[minmax(0,1fr)_32%_150px]': !!props.wide,
      }}
    >
      <div class="flex items-center gap-3 sm:contents">
        <div class="flex min-w-0 flex-1 items-center gap-2">
          {r().icon}
          <span class="truncate text-[13.5px] leading-5" title={r().hint} classList={{ 'text-ink': !r().gone, 'text-mute': !!r().gone }}>
            {r().name}
          </span>
        </div>
        <div class="num col-start-3 text-right text-[13.5px] leading-5 font-medium whitespace-nowrap text-ink" title={r().amountDetail}>
          {r().amount}
        </div>
      </div>
      <div class="flex items-center gap-3 text-[12px] leading-[18px] sm:contents">
        <Show when={r().detail}>
          <div class="num min-w-0 flex-1 truncate text-mute sm:col-start-1" classList={{ 'pl-[23px]': !!r().icon }}>
            {r().detail}
          </div>
        </Show>
        <Show when={r().machines?.text ?? r().tokens}>
          {(under) => (
            <div
              class="num ml-auto text-right whitespace-nowrap sm:col-start-3"
              classList={{ 'text-mute': !!r().machines, 'text-faint': !r().machines }}
            >
              {under()}
            </div>
          )}
        </Show>
      </div>
      <Bar
        part={r().size - (r().machines?.usd ?? 0)}
        more={r().machines?.usd}
        of={props.most}
        color={r().color}
        dim={dim()}
        class="max-sm:mt-1.5 sm:col-start-2 sm:row-span-2 sm:row-start-1"
      />
    </div>
  )
  return (
    <Show
      when={r().pick}
      fallback={
        <Show when={r().link} fallback={body()}>
          {(link) => (
            <a href={link()} class="block hover:bg-ink/[0.03]">
              {body()}
            </a>
          )}
        </Show>
      }
    >
      {(key) => (
        <button
          data-ui="button"
          type="button"
          class="block w-full text-left hover:bg-ink/[0.03]"
          classList={{ 'bg-ink/[0.05] hover:bg-ink/[0.06]': picked() }}
          aria-pressed={picked()}
          title={picked() ? 'Show everything again' : `Show only ${r().name}`}
          onClick={() => props.pick(key(), r().key)}
        >
          {body()}
        </button>
      )}
    </Show>
  )
}
