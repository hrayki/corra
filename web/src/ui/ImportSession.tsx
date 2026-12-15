import { For, Show, createMemo, createResource, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Search from 'lucide-solid/icons/search'
import { harnessOf, state } from '../lib/state'
import { agentSessions, importSession, machineLook } from '../lib/machines'
import type { FoundSession } from '../proto/FoundSession'
import { ago } from '../lib/format'
import { Menu } from './menus'
import { AgentIcon, ProviderIcon } from './icons'
import { href } from '../lib/route'
import { go } from '../lib/nav'
import { errorText } from '../lib/action'
import { MachineNotice } from './panel/WakeNotice'

const pill = 'inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint'

function folder(path: string, home: string) {
  return home && path.startsWith(home) ? '~' + path.slice(home.length) : path
}

const listedMachines = () =>
  Object.values(state.machines)
    .filter((m) => m.status !== 'destroyed' && m.status !== 'destroying' && !m.ephemeral)
    .sort((a, b) => a.name.localeCompare(b.name))

export function ImportSession(props: { machine?: string }) {
  const machine = () => props.machine ?? listedMachines().find((m) => m.status === 'connected')?.id
  const picked = () => state.machines[machine() ?? '']
  const awake = () => picked()?.status === 'connected'
  const [found] = createResource(
    () => (awake() ? machine() : undefined),
    (m) => agentSessions(m),
  )
  const listed = () => (awake() && !found.error ? found() : undefined)
  const home = () => (machine() ? (state.machines[machine()!]?.info?.home ?? '') : '')
  const where = () => state.machines[machine() ?? '']?.name ?? 'this machine'
  const [q, setQ] = createSignal('')
  const [into, setInto] = createSignal<string | null>(null)
  const [busy, setBusy] = createSignal<string | null>(null)
  const [error, setError] = createSignal('')
  const projects = createMemo(() => {
    const m = state.machines[machine() ?? '']
    return Object.values(state.projects)
      .filter((p) => p.default_machine === machine() || m?.project === p.id)
      .sort((a, b) => a.name.localeCompare(b.name))
  })
  const filtered = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return (listed()?.sessions ?? []).filter(
      (s) => !needle || s.title.toLowerCase().includes(needle) || s.cwd.toLowerCase().includes(needle),
    )
  })
  const bring = async (s: FoundSession) => {
    setError('')
    setBusy(s.id)
    try {
      const r = await importSession(machine()!, s.agent, s.id, into() ?? undefined)
      go({ kind: 'thread', id: r.thread })
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(null)
    }
  }

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-2 flex items-center gap-2">
          <a
            href={href({ kind: 'home' })}
            aria-label="Back"
            class="-ml-1 flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[20px] font-semibold tracking-tight">Bring in a session</h1>
        </div>
        <p class="mb-6 text-[13.5px] text-mute">
          Sessions the agents on {where()} have. The thread keeps the whole history and carries on the same session.
        </p>

        <div class="mb-3 flex flex-wrap items-center gap-x-4 gap-y-2 text-[13px]">
          <span class="inline-flex items-center gap-2">
            <span class="text-mute">From</span>
            <Menu
              label="From which machine"
              class={pill}
              items={listedMachines().map((m) => ({
                label: m.name,
                icon: <ProviderIcon provider={m.provider} mono size={14} />,
                hint: m.status === 'connected' ? undefined : machineLook(m).word,
                checked: machine() === m.id,
                onSelect: () => {
                  setInto(null)
                  go({ kind: 'import', machine: m.id })
                },
              }))}
            >
              <span>{where()}</span>
              <ChevronDown size={13} class="text-faint" />
            </Menu>
          </span>
          <span class="inline-flex items-center gap-2">
            <span class="text-mute">Into</span>
            <Menu
              label="Into which project"
              class={pill}
              items={[
                { label: 'Where it was', checked: into() === null, onSelect: () => setInto(null) },
                ...(projects().length ? (['sep'] as const) : []),
                ...projects().map((p) => ({ label: p.name, checked: into() === p.id, onSelect: () => setInto(p.id) })),
              ]}
            >
              <span>{projects().find((p) => p.id === into())?.name ?? 'Where it was'}</span>
              <ChevronDown size={13} class="text-faint" />
            </Menu>
          </span>
        </div>

        <div class="overflow-hidden rounded-xl border border-line">
          <label class="flex h-10 items-center gap-2 border-b border-line px-3 text-mute">
            <Search size={14} />
            <input
              class="min-w-0 flex-1 bg-transparent text-[13.5px] text-ink placeholder:text-faint"
              placeholder="Find a session"
              autofocus
              value={q()}
              onInput={(e) => setQ(e.currentTarget.value)}
            />
          </label>
          <div class="max-h-[60vh] overflow-y-auto">
            <Show when={machine()} fallback={<p class="px-3 py-3 text-[13px] text-faint">No machine is awake to look on.</p>}>
              <Show
                when={awake()}
                fallback={
                  <MachineNotice
                    project={state.projects[picked()?.project ?? '']}
                    machine={picked()}
                    name={where()}
                    box="flex items-center gap-3 px-3 py-2.5 text-[13px]"
                  />
                }
              >
                <Show when={!found.loading} fallback={<p class="px-3 py-3 text-[13px] text-faint">Looking for sessions…</p>}>
                  <Show when={!found.error} fallback={<p class="px-3 py-3 text-[13px] text-mute">{errorText(found.error)}</p>}>
                    <For each={filtered()} fallback={<p class="px-3 py-3 text-[13px] text-faint">No sessions to bring in.</p>}>
                      {(s) => (
                        <button
                          type="button"
                          class="flex w-full items-center gap-3 px-3 py-2 text-left hover:bg-ink/[0.03] disabled:opacity-60"
                          disabled={!!busy()}
                          onClick={() => void bring(s)}
                        >
                          <AgentIcon agent={s.agent} size={15} title={harnessOf(s.agent).name} />
                          <span class="min-w-0 flex-1">
                            <span class="block truncate text-[13.5px]">{s.title || 'Untitled session'}</span>
                            <span class="block truncate font-mono text-[11.5px] text-mute">{folder(s.cwd, home())}</span>
                          </span>
                          <span class="num shrink-0 text-right text-[11.5px] text-faint">
                            {busy() === s.id ? 'Bringing in…' : ago(s.updated_at)}
                          </span>
                        </button>
                      )}
                    </For>
                  </Show>
                </Show>
              </Show>
            </Show>
          </div>
        </div>
        <For each={listed()?.missed ?? []}>
          {(m) => (
            <p class="mt-2 flex items-start gap-2 text-[12.5px] text-mute">
              <AgentIcon agent={m.agent} size={13} class="mt-[2px]" />
              <span>{m.error}</span>
            </p>
          )}
        </For>
        <p class="mt-3 text-[12.5px] text-bad">{error()}</p>
      </div>
    </div>
  )
}
