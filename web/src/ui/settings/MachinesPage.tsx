import { For, Show, createMemo, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Copy from 'lucide-solid/icons/copy'
import Check from 'lucide-solid/icons/check'
import { backgroundOn, hubConnected, state } from '../../lib/state'
import { call } from '../../lib/transport'
import { paired, providerLabel, providerOf, providers } from '../../lib/catalog'
import { clock } from '../../lib/format'
import { createPairingCode, isAwake, machineLook, projectMachine, seenAgo } from '../../lib/machines'
import type { PairingCode } from '../../proto/PairingCode'
import type { Machine } from '../../proto/Machine'
import type { Project } from '../../proto/Project'
import { Btn, AddRow, InlineConfirm, Toggle, inputClass } from '../controls'
import { updateSettings } from '../../lib/hub'
import { ProjectIcon, ProviderIcon } from '../icons'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { href } from '../../lib/route'
import { go } from '../../lib/nav'
import { useAction } from '../../lib/action'
import { LinkBtn, code } from './shared'

const byState = (a: Machine, b: Machine) =>
  Number(b.status === 'connected') - Number(a.status === 'connected') || b.created_at - a.created_at

const goneMachine = (m: Machine) => providers().length > 0 && !providerOf(m.provider)

const countsTemporary = (m: Machine) => m.ephemeral && m.status !== 'destroyed' && m.status !== 'destroying' && m.status !== 'failed'

const temporaryIn = (projectId: string) => Object.values(state.machines).filter((m) => countsTemporary(m) && m.project === projectId).length

function machineDetails(m: Machine): string[] {
  const parts: string[] = []
  const expires = m.expires_at
  if (m.ephemeral && expires) parts.push(`until ${clock(expires)}`)
  const disk = m.info?.disk_used_mb
  if (disk) parts.push(`${(disk / 1024).toFixed(1)} GB of disk`)
  const seen = m.last_seen
  if (m.status === 'offline' && seen) parts.push(seenAgo(seen))
  return parts
}

export function MachinesPage() {
  const machines = createMemo(() =>
    Object.values(state.machines)
      .filter((m) => m.status !== 'destroyed')
      .sort(byState),
  )
  const projects = createMemo(() => Object.values(state.projects).sort((a, b) => a.name.localeCompare(b.name)))
  const pairedList = createMemo(() => machines().filter((m) => paired(m.provider)))
  const others = createMemo(() => {
    const pairedIds = new Set(pairedList().map((m) => m.id))
    const shown = new Set<string>()
    for (const p of projects()) {
      const m = projectMachine(p)
      if (m) shown.add(m.id)
    }
    return machines().filter((m) => !pairedIds.has(m.id) && !shown.has(m.id))
  })
  const awake = () => machines().filter(isAwake).length
  return (
    <Page title="Machines" subtitle={machines().length ? `${awake()} awake · ${machines().length} in all` : undefined}>
      <TemporaryMachines projects={projects()} machines={machines()} />
      <Projects list={projects()} />
      <PairedComputers list={pairedList()} />
      <Show when={others().length}>
        <OtherMachines list={others()} />
      </Show>
    </Page>
  )
}

function TemporaryMachines(props: { projects: Project[]; machines: Machine[] }) {
  const [error, setError] = createSignal('')
  const active = createMemo(() => props.machines.filter(countsTemporary))
  const byProject = createMemo(() => {
    const counts = new Map<string, number>()
    for (const m of active()) {
      if (m.project) counts.set(m.project, (counts.get(m.project) ?? 0) + 1)
    }
    return counts
  })
  const inUse = () => {
    const named = props.projects.filter((p) => byProject().has(p.id)).map((p) => `${p.name} ${byProject().get(p.id)}`)
    return named.length ? named.join(' · ') : 'None in use'
  }
  const editable = () => hubConnected() && !!state.settings
  return (
    <Section
      title="Temporary machines"
      hint="A fresh thread runs on its own temporary cloud machine, deleted when the thread settles or its time limit ends."
    >
      <Card>
        <Row title="Per project" detail={inUse()}>
          <LimitField
            label="Temporary machines per project"
            saved={state.settings?.temporary_machines_per_project ?? 3}
            max={100}
            invalid="Temporary machines per project is from 1 to 100."
            disabled={!editable()}
            save={(v) => updateSettings({ temporary_machines_per_project: v })}
            onError={setError}
          />
          <span class="text-mute">machines</span>
        </Row>
        <Row title="In all projects" detail={`${active().length} in use`}>
          <LimitField
            label="Temporary machines in all projects"
            saved={state.settings?.temporary_machines_total ?? 6}
            max={1000}
            invalid="Temporary machines in all projects is from 1 to 1000."
            disabled={!editable()}
            save={(v) => updateSettings({ temporary_machines_total: v })}
            onError={setError}
          />
          <span class="text-mute">machines</span>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function LimitField(props: {
  label: string
  saved: number
  max: number
  invalid: string
  disabled?: boolean
  save: (v: number) => Promise<unknown>
  onError: (e: string) => void
}) {
  const { run, busy } = useAction(props.onError)
  const [draft, setDraft] = createSignal<string | null>(null)
  let seq = 0
  const shown = () => draft() ?? String(props.saved)
  const commit = async (v: string) => {
    const trimmed = v.trim()
    if (!/^[0-9]+$/.test(trimmed) || Number(trimmed) < 1 || Number(trimmed) > props.max) {
      props.onError(props.invalid)
      return
    }
    if (Number(trimmed) === props.saved) {
      setDraft(null)
      return
    }
    const mine = ++seq
    setDraft(trimmed)
    return run(async () => {
      await props.save(Number(trimmed))
      if (mine === seq) setDraft(null)
    })
  }
  const typed = () => {
    const v = draft()?.trim()
    if (v === undefined) return
    if (v === String(props.saved)) setDraft(null)
    else void commit(v)
  }
  const step = (by: number) => {
    const v = shown().trim()
    const base = /^[0-9]+$/.test(v) ? Number(v) : props.saved
    const next = Math.min(props.max, Math.max(1, base + by))
    void commit(String(next))
  }
  return (
    <input
      data-ui="input"
      aria-label={props.label}
      class={`${inputClass} w-16 text-right tabular-nums disabled:opacity-40 max-md:h-10`}
      inputmode="numeric"
      disabled={props.disabled || busy()}
      value={shown()}
      onInput={(e) => setDraft(e.currentTarget.value)}
      onBlur={typed}
      onKeyDown={(e) => {
        if (e.key === 'Enter') typed()
        else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
          e.preventDefault()
          step(e.key === 'ArrowUp' ? 1 : -1)
        }
      }}
    />
  )
}

function Projects(props: { list: Project[] }) {
  const [error, setError] = createSignal('')
  return (
    <Section
      title="Projects"
      hint="The sidebar shows a project once it has open threads"
      note="Cloud machines sleep after 15 idle minutes and keep their disk."
    >
      <Card>
        <For each={props.list} fallback={<p class="px-4 py-3 text-[13px] text-mute">No projects yet.</p>}>
          {(p) => <ProjectRow p={p} onError={setError} />}
        </For>
        <Show when={hubConnected()}>
          <AddRow label="New project" onClick={() => go({ kind: 'new-project' })} />
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function ProjectRow(props: { p: Project; onError: (e: string) => void }) {
  const p = () => props.p
  const act = useAction(props.onError)
  const m = createMemo(() => projectMachine(p()))
  const personal = () => paired(p().provider) || (!!m() && paired(m()!.provider))
  const makes = () => !!providerOf(p().provider)?.creates_machines
  const open = () => Object.values(state.threads).filter((t) => t.project === p().id && !t.hidden_at && !t.settled_at).length
  const openText = () => (open() ? `${open()} open ${open() === 1 ? 'thread' : 'threads'}` : 'No open threads')
  const gone = () => !!m() && goneMachine(m()!)
  const canWake = () => !personal() && makes() && (!m() || m()!.status === 'asleep' || m()!.status === 'failed')
  const canSleep = () => !personal() && makes() && !!m() && isAwake(m()!)
  const pending = () => !personal() && !!m() && m()!.update_pending && !gone()
  const deletable = () => !personal() && !!m() && !gone() && m()!.status !== 'destroying'
  const run = (f: () => Promise<unknown>) => act.run(f).then(() => undefined)
  const updateRunner = () => run(() => call({ op: 'update_runner', machine: m()!.id }))
  const wake = () => run(() => call({ op: 'wake_project', project: p().id }))
  const sleep = () => run(() => call({ op: 'sleep_project', project: p().id }))
  const destroy = () => run(() => call({ op: 'destroy_machine', machine: m()!.id }))
  const detail = () => {
    const mm = m()
    const temporary = () => {
      const n = temporaryIn(p().id)
      return n ? [`${n} temporary ${n === 1 ? 'machine' : 'machines'}`] : []
    }
    if (!mm) return [personal() ? 'Personal computer' : providerLabel(p().provider), ...temporary(), openText()]
    if (goneMachine(mm)) return [`From ${mm.provider}, no longer in Corra`, ...temporary(), openText()]
    const provider = personal() ? 'Personal computer' : providerLabel(p().provider)
    return [`${provider} · ${mm.name}`, ...machineDetails(mm), ...temporary(), openText()]
  }
  return (
    <Row
      wide
      icon={
        <IconBox>
          <Show when={p().icon} fallback={<ProviderIcon provider={p().provider} size={16} />}>
            <ProjectIcon project={p()} size={24} />
          </Show>
        </IconBox>
      }
      title={
        <>
          <a href={href({ kind: 'project', id: p().id })} class="min-w-0 truncate underline-offset-2 hover:underline">
            {p().name}
          </a>
          <Show when={m()} fallback={<Dot tone="off" text="No machine yet" />}>
            {(mm) => <Dot tone={machineLook(mm()).tone} text={machineLook(mm()).word} />}
          </Show>
          <Show when={!personal() && m()?.update_pending}>
            <span class="rounded-md bg-warn/15 px-1.5 py-0.5 text-[11px] font-medium text-warn">Runner update pending</span>
          </Show>
        </>
      }
      detail={
        <span>
          <For each={detail()}>
            {(part, i) => (
              <>
                <span class="whitespace-nowrap">
                  {part}
                  <Show when={i() < detail().length - 1}>{'\u00a0·'}</Show>
                </span>{' '}
              </>
            )}
          </For>
        </span>
      }
    >
      <Show when={!personal()}>
        <Show when={canWake()}>
          <Btn small disabled={act.busy()} onClick={() => void wake()}>
            Wake
          </Btn>
        </Show>
        <Show when={canSleep()}>
          <Btn small disabled={act.busy()} onClick={() => void sleep()}>
            Sleep now
          </Btn>
        </Show>
        <Show when={pending()}>
          <Show
            when={backgroundOn(m()!.id)}
            fallback={
              <Btn small disabled={act.busy()} onClick={() => void updateRunner()}>
                {act.busy() ? 'Updating…' : 'Update runner'}
              </Btn>
            }
          >
            <InlineConfirm
              label="Update runner"
              kind="plain"
              confirmLabel="Stop background work and update"
              danger
              title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
              onConfirm={() => updateRunner()}
            />
          </Show>
        </Show>
      </Show>
      <LinkBtn href={href({ kind: 'project', id: p().id })}>Settings</LinkBtn>
      <Show when={deletable()}>
        <InlineConfirm
          label="Delete machine"
          kind="danger-ghost"
          confirmLabel="Delete machine"
          danger
          class="max-md:h-10"
          title="Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one."
          onConfirm={() => destroy()}
        />
      </Show>
      <Show when={!personal() && gone()}>
        <Btn small kind="ghost" title="Removes it from Corra. Anything it left on its provider stays there." onClick={() => void destroy()}>
          Forget
        </Btn>
      </Show>
    </Row>
  )
}

function PairedComputers(props: { list: Machine[] }) {
  const [pairing, setPairing] = createSignal<PairingCode | null>(null)
  const [error, setError] = createSignal('')
  const start = useAction(setError)
  const startPair = () => start.run(async () => setPairing(await createPairingCode()))
  const done = () => {
    setPairing(null)
    setError('')
  }
  return (
    <Section title="Paired computers" hint="Computers that run Corra's projects.">
      <Card>
        <Show when={pairing()}>
          {(p) => <PairingPanel code={p()} busy={start.busy()} onNew={() => void startPair()} onDone={done} onError={setError} />}
        </Show>
        <For each={props.list} fallback={<p class="px-4 py-3 text-[13px] text-mute">No paired computers yet.</p>}>
          {(m) => <PairedRow m={m} onError={setError} />}
        </For>
        <Show when={hubConnected() && !pairing()}>
          <AddRow label="Pair a computer" onClick={() => void startPair()} />
        </Show>
      </Card>
      <Problem text={start.error() || error()} />
    </Section>
  )
}

function PairingPanel(props: { code: PairingCode; busy: boolean; onNew: () => void; onDone: () => void; onError: (e: string) => void }) {
  const [copied, setCopied] = createSignal(false)
  const shown = () => (props.code.code.length === 8 ? `${props.code.code.slice(0, 4)}-${props.code.code.slice(4)}` : props.code.code)
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.code.command)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      props.onError("Couldn't copy it. Select the command and copy it by hand.")
    }
  }
  return (
    <>
      <Row
        title={<span class="font-mono text-[17px] font-semibold tracking-[0.14em]">{shown()}</span>}
        detail="Run this on a computer that has corra-runner installed. The code works once, within 10 minutes."
      >
        <Btn small kind="ghost" disabled={props.busy} onClick={props.onNew}>
          New code
        </Btn>
        <Btn small onClick={props.onDone}>
          Done
        </Btn>
      </Row>
      <div class="flex items-center gap-2 bg-panel px-4 py-3">
        <code class={`min-w-0 flex-1 overflow-x-auto ${code}`}>{props.code.command}</code>
        <Btn small kind="ghost" onClick={() => void copy()}>
          <Show when={copied()} fallback={<Copy size={13} />}>
            <Check size={13} class="text-ok" />
          </Show>
          {copied() ? 'Copied' : 'Copy'}
        </Btn>
      </div>
    </>
  )
}

function PairedRow(props: { m: Machine; onError: (e: string) => void }) {
  const [options, setOptions] = createSignal(false)
  const act = useAction(props.onError)
  const m = () => props.m
  const run = (f: () => Promise<unknown>) => act.run(f).then(() => undefined)
  const updateRunner = () => run(() => call({ op: 'update_runner', machine: m().id }))
  const remove = () => run(() => call({ op: 'remove_machine', machine: m().id }))
  const setPref = (patch: { use_hub_logins?: boolean; apply_setup?: boolean }) =>
    act.run(() => call({ op: 'update_machine', machine: m().id, ...patch }))
  const detail = () => ['Personal computer', ...machineDetails(m())]
  return (
    <>
      <Row
        wide
        icon={
          <IconBox>
            <ProviderIcon provider={m().provider} size={16} />
          </IconBox>
        }
        title={
          <>
            <span class="min-w-0 truncate">{m().name}</span>
            <Dot tone={machineLook(m()).tone} text={machineLook(m()).word} />
            <Show when={m().update_pending}>
              <span class="rounded-md bg-warn/15 px-1.5 py-0.5 text-[11px] font-medium text-warn">Runner update pending</span>
            </Show>
          </>
        }
        detail={
          <span>
            <For each={detail()}>
              {(part, i) => (
                <>
                  <span class="whitespace-nowrap">
                    {part}
                    <Show when={i() < detail().length - 1}>{'\u00a0·'}</Show>
                  </span>{' '}
                </>
              )}
            </For>
          </span>
        }
      >
        <Show when={m().update_pending}>
          <Show
            when={backgroundOn(m().id)}
            fallback={
              <Btn small disabled={act.busy()} onClick={() => void updateRunner()}>
                {act.busy() ? 'Updating…' : 'Update runner'}
              </Btn>
            }
          >
            <InlineConfirm
              label="Update runner"
              kind="plain"
              confirmLabel="Stop background work and update"
              danger
              title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
              onConfirm={() => updateRunner()}
            />
          </Show>
        </Show>
        <Show when={hubConnected()}>
          <Btn small kind="ghost" class={options() ? 'bg-ink/5 text-ink' : ''} onClick={() => setOptions(!options())}>
            Options
            <ChevronDown size={14} class="transition-transform duration-150" classList={{ 'rotate-180': options() }} />
          </Btn>
        </Show>
        <InlineConfirm
          label="Remove"
          kind="danger-ghost"
          confirmLabel="Remove"
          danger
          class="max-md:h-10"
          title="Signs its runner out and removes it from Corra. Its threads keep their history."
          onConfirm={() => remove()}
        />
      </Row>
      <Show when={options() && hubConnected()}>
        <Row inset indent title="Use the hub's agent logins" detail="Off uses this computer's own logins.">
          <Toggle
            label="Use the hub's agent logins"
            on={m().use_hub_logins}
            disabled={act.busy()}
            onChange={(v) => void setPref({ use_hub_logins: v })}
          />
        </Row>
        <Row
          inset
          indent
          title="Apply Corra's setup on this computer"
          detail="Projects' tools, packages and setup scripts, and the shared skills. Off, Corra installs and writes nothing here; the shared rules and agent settings still reach the threads it runs."
        >
          <Toggle
            label="Apply Corra's setup on this computer"
            on={m().apply_setup}
            disabled={act.busy()}
            onChange={(v) => void setPref({ apply_setup: v })}
          />
        </Row>
      </Show>
    </>
  )
}

function OtherMachines(props: { list: Machine[] }) {
  const [error, setError] = createSignal('')
  return (
    <Section title="Other machines" hint="Temporary machines and cloud machines without a project.">
      <Card>
        <For each={props.list}>{(m) => <MachineRow m={m} onError={setError} />}</For>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function MachineRow(props: { m: Machine; onError: (e: string) => void }) {
  const act = useAction(props.onError)
  const m = () => props.m
  const gone = () => goneMachine(m())
  const project = () => {
    const id = m().project
    return id ? state.projects[id] : undefined
  }
  const details = () => machineDetails(m())
  const run = (f: () => Promise<unknown>) => act.run(f).then(() => undefined)
  const updateRunner = () => run(() => call({ op: 'update_runner', machine: m().id }))
  const destroy = () => run(() => call({ op: 'destroy_machine', machine: m().id }))
  return (
    <Row
      wide
      icon={
        <IconBox>
          <ProviderIcon provider={m().provider} size={16} />
        </IconBox>
      }
      title={
        <>
          <span class="min-w-0 truncate">{m().name}</span>
          <Dot tone={machineLook(m()).tone} text={machineLook(m()).word} />
          <Show when={m().ephemeral}>
            <span class="rounded-md bg-ink/[0.07] px-1.5 py-0.5 text-[11px] font-medium text-mute">Temporary</span>
          </Show>
          <Show when={m().update_pending}>
            <span class="rounded-md bg-warn/15 px-1.5 py-0.5 text-[11px] font-medium text-warn">Runner update pending</span>
          </Show>
        </>
      }
      detail={
        <span class="block">
          <Show when={!gone()} fallback={`From ${m().provider}, no longer in Corra`}>
            {providerLabel(m().provider)}
            <Show when={project()}>
              {(p) => (
                <>
                  {' · '}
                  <a
                    href={href({ kind: 'project', id: p().id })}
                    class="inline-flex items-center gap-1 underline-offset-2 hover:text-ink hover:underline"
                  >
                    <ProjectIcon project={p()} size={13} />
                    {p().name}
                  </a>
                </>
              )}
            </Show>
            <For each={details()}>{(part) => <> · {part}</>}</For>
          </Show>
        </span>
      }
    >
      <Show when={m().update_pending}>
        <Show
          when={backgroundOn(m().id)}
          fallback={
            <Btn small disabled={act.busy()} onClick={() => void updateRunner()}>
              {act.busy() ? 'Updating…' : 'Update runner'}
            </Btn>
          }
        >
          <InlineConfirm
            label="Update runner"
            kind="plain"
            confirmLabel="Stop background work and update"
            danger
            title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
            onConfirm={() => updateRunner()}
          />
        </Show>
      </Show>
      <Show when={!gone() && m().status !== 'destroying'}>
        <InlineConfirm
          label="Delete"
          kind="danger-ghost"
          confirmLabel="Delete machine"
          danger
          class="max-md:h-10"
          title={
            m().ephemeral
              ? 'Deletes this temporary cloud machine and its disk.'
              : 'Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one.'
          }
          onConfirm={() => destroy()}
        />
      </Show>
      <Show when={gone()}>
        <Btn small kind="ghost" title="Removes it from Corra. Anything it left on its provider stays there." onClick={() => void destroy()}>
          Forget
        </Btn>
      </Show>
    </Row>
  )
}
