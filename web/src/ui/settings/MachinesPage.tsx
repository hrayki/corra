import { For, Show, createMemo, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Copy from 'lucide-solid/icons/copy'
import Check from 'lucide-solid/icons/check'
import Smartphone from 'lucide-solid/icons/smartphone'
import { backgroundOn, hubConnected, state } from '../../lib/state'
import { call } from '../../lib/transport'
import { paired, providerLabel, providerOf, providers } from '../../lib/catalog'
import { clock } from '../../lib/format'
import { createPairingCode, isAwake, isPhone, machineLook, projectMachine, seenAgo, temporaryInUse } from '../../lib/machines'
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
import { Menu } from '../menus'
import type { SettingChange } from '../../proto/SettingChange'
import { FlashNote, LinkBtn, code, useFlash } from './shared'

const byState = (a: Machine, b: Machine) =>
  Number(b.status === 'connected') - Number(a.status === 'connected') || b.created_at - a.created_at

const goneMachine = (m: Machine) => providers().length > 0 && !providerOf(m.provider)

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
    return machines().filter((m) => !pairedIds.has(m.id) && !shown.has(m.id) && !isPhone(m))
  })
  const awake = () => machines().filter(isAwake).length
  return (
    <Page title="Machines" subtitle={machines().length ? `${awake()} awake · ${machines().length} in all` : undefined}>
      <IdleMachines />
      <Phone />
      <Projects list={projects()} />
      <TemporaryMachines />
      <PairedComputers list={pairedList()} />
      <Show when={others().length}>
        <OtherMachines list={others()} />
      </Show>
    </Page>
  )
}

function IdleMachines() {
  const [error, setError] = createSignal('')
  const flash = useFlash()
  const act = useAction(setError)
  const [draft, setDraft] = createSignal<string | null>(null)
  let seq = 0
  const saved = () => state.settings?.idle_minutes ?? 15
  const shown = () => draft() ?? String(saved())
  const commit = async (v: string) => {
    const trimmed = v.trim()
    const n = /^[0-9]+$/.test(trimmed) ? Number(trimmed) : NaN
    if (!Number.isSafeInteger(n) || n < 1 || n > 1440) {
      setError('A whole number of minutes from 1 to 1440 (24 hours).')
      return
    }
    const mine = ++seq
    setDraft(trimmed)
    const ok = await act.run(async () => {
      await updateSettings({ idle_minutes: n })
      if (mine === seq) setDraft(null)
    })
    if (ok) flash.flash()
  }
  const typed = () => {
    const v = draft()?.trim()
    if (v === undefined) return
    if (v === String(saved())) setDraft(null)
    else void commit(v)
  }
  const step = (by: number) => {
    const v = shown().trim()
    const parsed = /^[0-9]+$/.test(v) ? Number(v) : NaN
    const base = Number.isSafeInteger(parsed) && parsed >= 1 && parsed <= 1440 ? parsed : saved()
    void commit(String(Math.min(1440, Math.max(1, base + by))))
  }
  return (
    <Show when={hubConnected()}>
      <Section title="Cloud machines">
        <Card>
          <Row
            title="Sleep idle machines"
            detail="With nothing running. A machine showing a thread or waiting on an answer gets an hour, and one awake only to compact gets 2 minutes. The Android phone follows this too."
          >
            <span class="text-mute">after</span>
            <input
              data-ui="input"
              aria-label="Sleep idle machines after minutes"
              class={`${inputClass} w-16 text-right tabular-nums max-md:h-10`}
              inputmode="numeric"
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
            <span class="text-mute">minutes</span>
            <FlashNote show={flash.on()} />
          </Row>
        </Card>
        <Problem text={error()} />
      </Section>
    </Show>
  )
}

const phoneSizeLabel = (size: string) => {
  const [cpu, memory] = size.split('x')
  return `${cpu} CPUs, ${memory} GB`
}

function Phone() {
  const { run, busy, error } = useAction()
  const toggleFlash = useFlash()
  const sizeFlash = useFlash()
  const on = () => state.settings?.phone ?? false
  const size = () => state.settings?.phone_size ?? '4x8'
  const provider = () => providerOf(state.phone?.provider)
  const missing = () => !on() && provider()?.connected === false
  const set = async (change: SettingChange, target: ReturnType<typeof useFlash>) => {
    const ok = await run(() => updateSettings(change))
    if (ok) target.flash()
  }
  return (
    <Show when={hubConnected()}>
      <Section title="Android phone" hint="One Android 14 phone for the whole hub. Threads get the phone tools while it is on.">
        <Card>
          <Row
            icon={
              <IconBox>
                <Smartphone size={16} />
              </IconBox>
            }
            title="Android phone"
            detail={
              missing()
                ? `It runs on ${provider()!.label}: add its key in Keys first.`
                : 'Turning it off deletes the phone machine and its apps.'
            }
          >
            <Toggle label="Android phone" on={on()} disabled={busy() || missing()} onChange={(v) => void set({ phone: v }, toggleFlash)} />
            <FlashNote show={toggleFlash.on()} />
          </Row>
          <Show when={on()}>
            <Row title="Size" detail="A new size applies the next time the phone wakes, and keeps its apps.">
              <Menu
                label="The phone's size"
                class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint"
                items={(state.phone?.sizes ?? []).map((s) => ({
                  label: phoneSizeLabel(s),
                  checked: s === size(),
                  onSelect: () => void set({ phone_size: s }, sizeFlash),
                }))}
              >
                <span>{phoneSizeLabel(size())}</span>
                <ChevronDown size={13} class="text-faint" />
              </Menu>
              <FlashNote show={sizeFlash.on()} />
            </Row>
          </Show>
        </Card>
        <Problem text={error()} />
      </Section>
    </Show>
  )
}

function Projects(props: { list: Project[] }) {
  const [error, setError] = createSignal('')
  const minutes = () => state.settings?.idle_minutes ?? 15
  return (
    <Section
      title="Projects"
      hint="The sidebar shows a project once it has open threads"
      note={`Cloud machines sleep after ${minutes()} idle ${minutes() === 1 ? 'minute' : 'minutes'} and keep their disk.`}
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

function TemporaryMachines() {
  const [error, setError] = createSignal('')
  const inUse = createMemo(() => Object.values(state.machines).filter(temporaryInUse))
  const perProject = createMemo(() => {
    const counts = new Map<string, number>()
    for (const m of inUse()) if (m.project) counts.set(m.project, (counts.get(m.project) ?? 0) + 1)
    const rows = Object.values(state.projects)
      .sort((a, b) => a.name.localeCompare(b.name))
      .map((p) => `${p.name} ${counts.get(p.id) ?? 0}`)
    for (const [id, count] of counts) if (!state.projects[id]) rows.push(`${id} ${count}`)
    return rows
  })
  return (
    <Section title="Temporary machines" hint="Fresh threads each run on their own temporary cloud machine.">
      <Card>
        <Row title="Per project" detail="The most temporary machines one project can have at once.">
          <TemporaryLimitField
            label="Temporary machines per project"
            saved={state.settings?.max_temporary_machines_per_project ?? 3}
            save={(n) => updateSettings({ max_temporary_machines_per_project: n })}
            onError={setError}
          />
        </Row>
        <Row title="In total" detail="The most temporary machines the hub can have at once.">
          <TemporaryLimitField
            label="Temporary machines in total"
            saved={state.settings?.max_temporary_machines_total ?? 6}
            save={(n) => updateSettings({ max_temporary_machines_total: n })}
            onError={setError}
          />
        </Row>
        <Row title="In use" detail={perProject().length ? perProject().join(' · ') : 'No projects yet.'}>
          <span class="tabular-nums text-mute">{inUse().length} in total</span>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function TemporaryLimitField(props: { label: string; saved: number; save: (n: number) => Promise<unknown>; onError: (e: string) => void }) {
  const { run } = useAction(props.onError)
  const flash = useFlash()
  const [draft, setDraft] = createSignal<string | null>(null)
  const shown = () => draft() ?? String(props.saved)
  const commit = () => {
    const raw = draft()
    if (raw === null) return
    const value = raw.trim()
    const n = /^[1-9][0-9]*$/.test(value) ? Number(value) : NaN
    if (!Number.isInteger(n) || n < 1 || n > 100) {
      props.onError(`${props.label} must be between 1 and 100.`)
      return
    }
    if (n === props.saved) {
      setDraft(null)
      return
    }
    void (async () => {
      const ok = await run(async () => {
        await props.save(n)
        setDraft(null)
      })
      if (ok) flash.flash()
    })()
  }
  return (
    <span class="inline-flex items-center gap-2">
      <input
        data-ui="input"
        aria-label={props.label}
        class={`${inputClass} w-16 text-right tabular-nums max-md:h-10`}
        inputmode="numeric"
        value={shown()}
        onInput={(e) => setDraft(e.currentTarget.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === 'Enter') commit()
        }}
      />
      <FlashNote show={flash.on()} />
    </span>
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
    if (!mm) return [personal() ? 'Personal computer' : providerLabel(p().provider), openText()]
    if (goneMachine(mm)) return [`From ${mm.provider}, no longer in Corra`, openText()]
    const provider = personal() ? 'Personal computer' : providerLabel(p().provider)
    return [`${provider} · ${mm.name}`, ...machineDetails(mm), openText()]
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
                <span class="[overflow-wrap:anywhere]">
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
              detail="Updating restarts the runner. Commands and agents running in the background on this machine stop."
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
          detail="Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one."
          onConfirm={() => destroy()}
        />
      </Show>
      <Show when={!personal() && gone()}>
        <InlineConfirm
          label="Forget"
          kind="danger-ghost"
          confirmLabel="Forget"
          danger
          class="max-md:h-10"
          detail="Removes it from Corra. Anything it left on its provider stays there."
          onConfirm={() => destroy()}
        />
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
                  <span class="[overflow-wrap:anywhere]">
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
              detail="Updating restarts the runner. Commands and agents running in the background on this machine stop."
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
          confirmLabel="Remove from Corra"
          danger
          class="max-md:h-10"
          detail="Signs its runner out and removes it from Corra. Its threads keep their history."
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
          detail={
            m().ephemeral
              ? 'Deletes this temporary cloud machine and its disk.'
              : 'Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one.'
          }
          onConfirm={() => destroy()}
        />
      </Show>
      <Show when={gone()}>
        <InlineConfirm
          label="Forget"
          kind="danger-ghost"
          confirmLabel="Forget"
          danger
          class="max-md:h-10"
          detail="Removes it from Corra. Anything it left on its provider stays there."
          onConfirm={() => destroy()}
        />
      </Show>
    </Row>
  )
}
