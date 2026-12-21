import { For, Show, createSignal } from 'solid-js'
import { duration } from '../../lib/format'
import { state } from '../../lib/state'
import { money } from '../../lib/usageStats'
import type { ExaSpend } from '../../proto/ExaSpend'
import type { MachineSpend } from '../../proto/MachineSpend'
import type { UsageReport } from '../../proto/UsageReport'

const SHOWN_EXA = 10
const estimated = (usd: number, atMost = false) => (atMost ? `up to ${money(usd)}` : `${money(usd)} est.`)
const atMost = (m: MachineSpend) => m.at_most && m.usd > 0
const projectName = (id: string) => state.projects[id]?.name ?? 'Deleted project'
const machineProject = (m: MachineSpend) => (m.project ? projectName(m.project) : 'No project')
const machineDetail = (m: MachineSpend) => {
  const parts = [`${m.provider_label}${m.kind ? ` ${m.kind}` : ''}`, m.size]
  if (m.disk_gb) parts.push(`${m.disk_gb} GB disk`)
  if (m.awake_ms > 0) parts.push(`awake ${duration(m.awake_ms)}`)
  if (m.asleep_ms > 0) parts.push(`asleep ${duration(m.asleep_ms)}`)
  return parts.join(' · ')
}
const threadName = (e: ExaSpend) => (e.thread ? (state.threads[e.thread]?.title ?? 'Deleted thread') : 'Deleted thread')
const exaDetail = (e: ExaSpend) => {
  const parts = [projectName(e.project)]
  if (e.searches > 0) parts.push(`${e.searches.toLocaleString('en-US')} ${e.searches === 1 ? 'search' : 'searches'}`)
  if (e.fetches > 0) parts.push(`${e.fetches.toLocaleString('en-US')} ${e.fetches === 1 ? 'fetch' : 'fetches'}`)
  const other = e.calls - e.searches - e.fetches
  if (other > 0) parts.push(`${other.toLocaleString('en-US')} other`)
  return parts.join(' · ')
}

export function CorraSpend(props: { report: UsageReport }) {
  const machines = () => props.report.machines ?? []
  const exa = () => props.report.exa ?? []
  const [allExa, setAllExa] = createSignal(false)
  const shownExa = () => (allExa() ? exa() : exa().slice(0, SHOWN_EXA))
  const machineTotal = () => machines().reduce((sum, m) => sum + m.usd, 0)
  const exaTotal = () => exa().reduce((sum, e) => sum + e.usd, 0)
  return (
    <section>
      <div class="mb-2.5 flex flex-wrap items-baseline gap-x-2.5 gap-y-1 px-1">
        <h2 class="text-[13.5px] font-semibold">Corra costs</h2>
        <span class="text-[12.5px] text-mute">Machines and Exa, estimated from list prices</span>
      </div>
      <div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <div class="min-w-0 overflow-hidden rounded-xl border border-line bg-raised">
          <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 px-4 py-3">
            <h3 class="text-[13px] font-semibold text-ink">Machines</h3>
            <span class="num text-[13px] font-medium text-ink">{estimated(machineTotal(), machines().some(atMost))}</span>
          </div>
          <div class="divide-y divide-line border-t border-line">
            <For each={machines()}>
              {(m) => (
                <div class="flex items-start gap-3 px-4 py-2.5">
                  <div class="min-w-0 flex-1">
                    <div class="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                      <span class="min-w-0 truncate text-[13.5px] font-medium text-ink" title={m.name}>
                        {m.name}
                      </span>
                      <span class="min-w-0 truncate text-[12px] text-mute">{machineProject(m)}</span>
                    </div>
                    <div class="num mt-0.5 text-[12px] break-words text-mute">{machineDetail(m)}</div>
                  </div>
                  <span class="num shrink-0 text-right text-[13px] font-medium text-ink">{estimated(m.usd, atMost(m))}</span>
                </div>
              )}
            </For>
            <Show when={machines().length === 0}>
              <p class="px-4 py-3 text-[12.5px] text-mute">No machine spend in this range.</p>
            </Show>
          </div>
        </div>
        <div class="min-w-0 overflow-hidden rounded-xl border border-line bg-raised">
          <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 px-4 py-3">
            <h3 class="text-[13px] font-semibold text-ink">Exa searches</h3>
            <span class="num text-[13px] font-medium text-ink">{estimated(exaTotal())}</span>
          </div>
          <div class="divide-y divide-line border-t border-line">
            <For each={shownExa()}>
              {(e) => (
                <div class="flex items-start gap-3 px-4 py-2.5">
                  <div class="min-w-0 flex-1">
                    <div class="truncate text-[13.5px] font-medium text-ink" title={threadName(e)}>
                      {threadName(e)}
                    </div>
                    <div class="num mt-0.5 text-[12px] break-words text-mute">{exaDetail(e)}</div>
                  </div>
                  <span class="num shrink-0 text-right text-[13px] font-medium text-ink">{estimated(e.usd)}</span>
                </div>
              )}
            </For>
            <Show when={!allExa() && exa().length > SHOWN_EXA}>
              <button
                data-ui="button"
                type="button"
                class="h-10 w-full px-4 text-left text-[13px] text-mute hover:bg-ink/[0.03] hover:text-ink"
                onClick={() => setAllExa(true)}
              >
                Show {exa().length - SHOWN_EXA} more
              </button>
            </Show>
            <Show when={exa().length === 0}>
              <p class="px-4 py-3 text-[12.5px] text-mute">No Exa searches in this range.</p>
            </Show>
          </div>
        </div>
      </div>
      <p class="mt-2 px-1 text-[12.5px] text-mute">
        Every amount here is an estimate from each provider's published list prices. Paired computers cost nothing and aren't included.
        <Show when={machines().some(atMost)}>
          {' '}
          “Up to” marks a provider that bills only the CPU and memory a machine uses. Corra knows its size, not its use, so the bill is
          lower.
        </Show>
      </p>
    </section>
  )
}
