import { For, Show, createMemo, createSignal, onCleanup } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Search from '~glyph/magnifying-glass'
import { harnessOf, state } from '../lib/state'
import { agentSessions, agentSignIn, cancelAgentSignIn, finishAgentSignIn, importSession, isPhone, machineLook } from '../lib/machines'
import type { FoundSession } from '../proto/FoundSession'
import type { Missed } from '../proto/Missed'
import type { AgentSignIn } from '../proto/AgentSignIn'
import { SignInForm } from './SignInForm'
import { Btn } from './controls'
import { ago } from '../lib/format'
import { Menu } from './menus'
import { AgentIcon, ProviderIcon } from './icons'
import { href } from '../lib/route'
import { replaceRoute } from '../lib/nav'
import { createKept } from '../lib/kept'
import { errorText } from '../lib/action'
import { MachineNotice } from './panel/WakeNotice'

const pill = 'inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint'

function folder(path: string, home: string) {
  return home && path.startsWith(home) ? '~' + path.slice(home.length) : path
}

const listedMachines = () =>
  Object.values(state.machines)
    .filter((m) => m.status !== 'destroyed' && m.status !== 'destroying' && !m.ephemeral && !isPhone(m))
    .sort((a, b) => a.name.localeCompare(b.name))

const defaultMachine = (machines: ReturnType<typeof listedMachines>) => machines.find((m) => m.status === 'connected') ?? machines[0]

export function ImportSession(props: { machine?: string }) {
  const machine = () => props.machine ?? defaultMachine(listedMachines())?.id
  const picked = () => state.machines[machine() ?? '']
  const awake = () => picked()?.status === 'connected'
  const found = createKept(
    'sessions-to-bring',
    () => awake() && { machine: machine()! },
    (a) => agentSessions(a.machine),
  )
  const listed = found.value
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
      replaceRoute({ kind: 'thread', id: r.thread })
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
            data-nav="back"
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
                  replaceRoute({ kind: 'import', machine: m.id })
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
              data-ui="input"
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
                <Show when={listed() || found.error()} fallback={<p class="px-3 py-3 text-[13px] text-faint">Looking for sessions…</p>}>
                  <Show when={listed()} fallback={<p class="px-3 py-3 text-[13px] text-mute">{errorText(found.error())}</p>}>
                    <For each={filtered()} fallback={<p class="px-3 py-3 text-[13px] text-faint">No sessions to bring in.</p>}>
                      {(s) => (
                        <button
                          data-ui="button"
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
            <Show
              when={m.sign_in}
              fallback={
                <p class="mt-2 flex items-start gap-2 text-[12.5px] text-mute">
                  <AgentIcon agent={m.agent} size={13} class="mt-[2px]" />
                  <span>{m.error}</span>
                </p>
              }
            >
              <SignInHere machine={machine()!} where={where()} missed={m} onDone={() => void found.ask()} />
            </Show>
          )}
        </For>
        <p class="mt-3 text-[12.5px] text-bad">{error()}</p>
      </div>
    </div>
  )
}

function SignInHere(props: { machine: string; where: string; missed: Missed; onDone: () => void }) {
  const name = () => harnessOf(props.missed.agent).name
  const [started, setStarted] = createSignal<AgentSignIn | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  const start = async () => {
    setError('')
    setBusy(true)
    try {
      setStarted(await agentSignIn(props.machine, props.missed.agent))
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  const finish = async (code: string) => {
    const s = started()
    if (!s) return
    setError('')
    try {
      await finishAgentSignIn(props.machine, s.attempt, code)
      setStarted(null)
      props.onDone()
    } catch (e) {
      setStarted(null)
      setError(errorText(e))
    }
  }
  const cancel = () => {
    const s = started()
    setStarted(null)
    if (s) void cancelAgentSignIn(props.machine, s.attempt).catch((e) => setError(errorText(e)))
  }
  onCleanup(cancel)
  return (
    <div class="mt-3 rounded-xl border border-line px-3 py-3">
      <Show
        when={started()}
        fallback={
          <div class="flex items-start gap-2">
            <AgentIcon agent={props.missed.agent} size={15} class="mt-[2px]" />
            <div class="min-w-0 flex-1">
              <p class="text-[13.5px]">
                {name()} isn't signed in on {props.where}, so Corra can't list its sessions.
              </p>
              <p class="mt-0.5 text-[12.5px] text-mute">Sign in here and they show up in the list.</p>
            </div>
            <Btn kind="primary" disabled={busy()} onClick={() => void start()}>
              {busy() ? 'Starting…' : 'Sign in'}
            </Btn>
          </div>
        }
      >
        {(s) => (
          <SignInForm
            title={`Sign in to ${name()} on ${props.where}`}
            detail="Sign in on the page, then paste the code it shows you, or the address it lands on."
            link="Open the sign-in page"
            note={`The code goes straight to ${props.where}.`}
            url={s().url}
            onSend={finish}
            onCancel={cancel}
          />
        )}
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </div>
  )
}
