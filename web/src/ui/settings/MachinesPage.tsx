import { For, Show, createEffect, createMemo, createSignal, on, type JSX } from 'solid-js'
import Copy from '~glyph/copy-simple'
import Check from 'lucide-solid/icons/check'
import Smartphone from '~glyph/device-mobile'
import { hubAround, state } from '../../lib/state'
import { call } from '../../lib/transport'
import { kindOf, paired, providerLabel, providerOf, providers, sizeLabel } from '../../lib/catalog'
import { clock, listed, minutesText } from '../../lib/format'
import { homeName, managersIn } from '../../lib/managers'
import { createPairingCode, diskText, isAwake, isPhone, machineLook, machineTitle, projectMachine, seenAgo } from '../../lib/machines'
import type { PairingCode } from '../../proto/PairingCode'
import type { Machine } from '../../proto/Machine'
import type { Project } from '../../proto/Project'
import { AddRow, Btn, InlineConfirm, Pick, Toggle } from '../controls'
import { updateSettings } from '../../lib/hub'
import { ProjectIcon, ProviderIcon } from '../icons'
import { Card, Fold, Page, Problem, Row, Section, Setting } from '../kit'
import { NameField } from '../NameField'
import { Told } from '../Told'
import { Dot } from '../status'
import { DeleteMachine, MachineStanding, MachineTrouble, UpdateRunner } from '../MachineParts'
import { href } from '../../lib/route'
import { replaceRoute, route } from '../../lib/nav'
import { useAction, type Action } from '../../lib/action'
import type { HubSettings } from '../../proto/HubSettings'
import { HOSTS } from '../../lib/hosts'
import { Servers } from './Servers'
import { LinkBtn, code, counted, hasSecret, panelText, wholeNumber, withCurrent } from './shared'

type Entry =
  | { kind: 'project'; key: string; name: string; project: Project; machine?: Machine; older: Machine[] }
  | { kind: 'computer'; key: string; name: string; machine: Machine; projects: Project[] }
  | { kind: 'other'; key: string; name: string; machine: Machine }

function entries(): Entry[] {
  const live = Object.values(state.machines).filter((m) => m.status !== 'destroyed' && !isPhone(m))
  const projects = Object.values(state.projects)
  const listedIds = new Set<string>()
  const out: Entry[] = []
  for (const m of live.filter((m) => paired(m.provider))) {
    listedIds.add(m.id)
    out.push({ kind: 'computer', key: m.id, name: m.name, machine: m, projects: projects.filter((p) => projectMachine(p)?.id === m.id) })
  }
  for (const p of projects) {
    const machine = projectMachine(p)
    if (machine && listedIds.has(machine.id)) continue
    if (machine) listedIds.add(machine.id)
    const older = live.filter(
      (m) => m.project === p.id && !m.ephemeral && !listedIds.has(m.id) && (m.status === 'failed' || m.status === 'destroying'),
    )
    for (const m of older) listedIds.add(m.id)
    out.push({ kind: 'project', key: p.id, name: p.trusted ? homeName(p.id) : p.name, project: p, machine, older })
  }
  const others = live
    .filter((m) => !listedIds.has(m.id))
    .map((m): Entry => ({ kind: 'other', key: m.id, name: machineTitle(m), machine: m }))
  return [...out, ...others]
}

function urgency(e: Entry): number {
  const m = e.machine
  if (!m) return 3
  const tone = machineLook(m).tone
  return tone === 'bad' ? 0 : tone === 'warn' || m.trouble ? 1 : isAwake(m) ? 2 : 3
}

function inOrder(list: Entry[], first: Map<string, number>): Entry[] {
  for (const e of list) if (!first.has(e.key)) first.set(e.key, urgency(e))
  return [...list].sort((a, b) => first.get(a.key)! - first.get(b.key)! || a.name.localeCompare(b.name))
}

export function MachinesPage() {
  const first = new Map<string, number>()
  const list = createMemo(() => inOrder(entries(), first))
  const keys = createMemo(() => list().map((e) => e.key))
  const machines = createMemo(() => Object.values(state.machines).filter((m) => m.status !== 'destroyed'))
  return (
    <Page title="Machines" subtitle={machines().length ? `${machines().filter(isAwake).length} of ${machines().length} awake` : undefined}>
      <section>
        <Card>
          <For
            each={keys()}
            fallback={<p class="px-4 py-3 text-[13px] text-mute">A project gets its machine when its first thread starts.</p>}
          >
            {(key) => <Show when={list().find((e) => e.key === key)}>{(e) => <MachineFold entry={e()} />}</Show>}
          </For>
          <Show when={hubAround() && state.settings}>{(settings) => <Phone settings={settings()} />}</Show>
          <Show when={hubAround()}>
            <PairComputer />
          </Show>
        </Card>
      </section>
      <Servers />
      <Show when={hubAround() && state.settings}>{(settings) => <Running settings={settings()} />}</Show>
    </Page>
  )
}

const goneMachine = (m: Machine) => providers().length > 0 && !providerOf(m.provider)

function machineFacts(m: Machine): string[] {
  return [paired(m.provider) ? '' : m.name, diskText(m), m.status === 'offline' && m.last_seen ? seenAgo(m.last_seen) : ''].filter(Boolean)
}

function openThreads(p: Project): string {
  const n = Object.values(state.threads).filter((t) => t.project === p.id && !t.hidden_at && !t.settled_at).length
  return n ? counted(n, 'open thread') : 'no open threads'
}

function where(e: Entry): string {
  if (e.kind === 'computer') {
    const names = e.projects.map((p) => (p.trusted ? homeName(p.id) : p.name))
    return names.length ? `Your computer, runs ${listed(names)}` : 'Your computer'
  }
  const m = e.machine
  if (m && goneMachine(m)) return `From ${m.provider}, no longer in Corra`
  const provider = m?.provider ?? (e.kind === 'project' ? e.project.provider : '')
  if (paired(provider)) return 'Your computer'
  if (provider === 'server') {
    const kind = m?.kind ?? (e.kind === 'project' ? e.project.kind : undefined)
    return `On ${state.servers.find((s) => s.id === kind)?.name ?? 'a removed server'}`
  }
  const kind = m?.kind ?? (e.kind === 'project' ? e.project.kind : undefined)
  const wanted = m?.size ?? (e.kind === 'project' ? e.project.size : '')
  const size = kindOf(provider, kind)?.limits && sizeLabel(wanted)
  const until = m?.ephemeral && m.expires_at ? `until ${clock(m.expires_at)}` : ''
  return [providerLabel(provider), size, until].filter(Boolean).join(' · ')
}

function EntryIcon(props: { entry: Entry }) {
  const project = () => (props.entry.kind === 'project' ? props.entry.project : undefined)
  const provider = () => props.entry.machine?.provider ?? project()?.provider ?? ''
  return (
    <Show when={project()?.icon ? project() : undefined} fallback={<ProviderIcon provider={provider()} size={17} />}>
      {(p) => <ProjectIcon project={p()} size={20} />}
    </Show>
  )
}

function MachineFold(props: { entry: Entry }) {
  const act = useAction()
  const [open, setOpen] = createSignal(false)
  const facts = () => {
    const e = props.entry
    const own = e.machine ? machineFacts(e.machine) : []
    if (e.kind === 'project' && !e.project.trusted) own.push(openThreads(e.project))
    const text = own.join(' · ')
    return e.machine ? text : `${text.charAt(0).toUpperCase()}${text.slice(1)}`
  }
  const troubled = () => {
    if (act.error()) return undefined
    const older = props.entry.kind === 'project' ? props.entry.older : []
    return [props.entry.machine, ...older].find((m) => m?.trouble)
  }
  return (
    <div>
      <Fold
        icon={<EntryIcon entry={props.entry} />}
        name={props.entry.name}
        detail={where(props.entry)}
        value={<MachineStanding machine={props.entry.machine} />}
        problem={act.error()}
        open={open()}
        onToggle={() => setOpen(!open())}
      >
        <Show when={props.entry.kind === 'computer' && hubAround()}>
          <ComputerSettings m={props.entry.machine!} act={act} />
        </Show>
        <div class="px-4 py-3 sm:pl-[var(--indent,1rem)]">
          <p class="text-[12.5px] text-mute tabular-nums [overflow-wrap:anywhere]">{facts()}</p>
          <Show when={props.entry.machine?.update_pending && !props.entry.machine.updating}>
            <p class="mt-1 text-[12.5px] text-mute">Its runner updates itself once nothing is running here.</p>
          </Show>
          <Actions entry={props.entry} act={act} />
        </div>
        <Show when={props.entry.kind === 'project' && props.entry.older.length}>
          <OlderMachines machines={(props.entry as { older: Machine[] }).older} act={act} />
        </Show>
      </Fold>
      <MachineTrouble machine={troubled()} />
    </div>
  )
}

function OlderMachines(props: { machines: Machine[]; act: Action }) {
  const failed = () => props.machines.filter((m) => m.status === 'failed')
  const going = () => props.machines.length - failed().length
  const remove = async () => {
    for (const m of failed()) await call({ op: 'destroy_machine', machine: m.id, anyway: true })
  }
  return (
    <Row
      indent
      title={counted(props.machines.length, 'earlier machine')}
      detail={[failed().length && `${failed().length} didn’t start`, going() && `${going()} being removed`].filter(Boolean).join(', ')}
    >
      <Show when={failed().length}>
        <InlineConfirm
          label={failed().length === 1 ? 'Delete it' : 'Delete them'}
          kind="danger-ghost"
          danger
          class="max-md:h-10"
          detail="Also deletes what the provider may have made of them."
          onConfirm={() => props.act.run(remove)}
        />
      </Show>
    </Row>
  )
}

function Actions(props: { entry: Entry; act: Action }) {
  const m = () => props.entry.machine
  const computer = () => props.entry.kind === 'computer'
  const cloud = () => !computer() && (props.entry.kind !== 'project' || !paired(props.entry.project.provider))
  const project = () => (props.entry.kind === 'project' ? props.entry.project : undefined)
  const projects = () => (props.entry.kind === 'computer' ? props.entry.projects : project() ? [project()!] : [])
  const gone = () => !!m() && goneMachine(m()!)
  const makes = () => !!project() && !!providerOf(project()!.provider)?.creates_machines
  const canWake = () => makes() && (!m() || m()!.status === 'asleep' || m()!.status === 'failed')
  const canSleep = () => makes() && !!m() && isAwake(m()!)
  const run = (f: () => Promise<unknown>) => props.act.run(f)
  const button = (label: string, f: () => Promise<unknown>) => (
    <Btn small class="max-md:h-10" disabled={props.act.busy()} onClick={() => void run(f)}>
      {label}
    </Btn>
  )
  return (
    <div class="mt-2.5 flex flex-wrap items-center gap-2">
      <Show when={canWake()}>{button('Wake', () => call({ op: 'wake_project', project: project()!.id }))}</Show>
      <Show when={canSleep()}>{button('Sleep now', () => call({ op: 'sleep_project', project: project()!.id }))}</Show>
      <Show when={m()?.update_pending && !gone()}>
        <UpdateRunner machine={m()!} disabled={props.act.busy()} run={run} />
      </Show>
      <For each={projects()}>
        {(p) => (
          <Show
            when={p.trusted}
            fallback={
              <LinkBtn href={href({ kind: 'project', id: p.id })}>{projects().length > 1 ? `Open ${p.name}` : 'Open project'}</LinkBtn>
            }
          >
            <For each={managersIn(p.id)}>{(t) => <LinkBtn href={href({ kind: 'manager', id: t.id })}>Open {t.title}</LinkBtn>}</For>
          </Show>
        )}
      </For>
      <Show when={cloud() && m() && !gone() && m()!.status !== 'destroying'}>
        <DeleteMachine
          machine={m()}
          class="max-md:h-10"
          run={run}
          detail={
            m()!.ephemeral
              ? 'Deletes this temporary cloud machine and its disk.'
              : 'Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one.'
          }
          remove={(anyway) => call({ op: 'destroy_machine', machine: m()!.id, anyway })}
        />
      </Show>
      <Show when={cloud() && gone()}>
        <InlineConfirm
          label="Forget"
          kind="danger-ghost"
          danger
          class="max-md:h-10"
          detail="Removes it from Corra. Anything it left on its provider stays there."
          onConfirm={() => run(() => call({ op: 'destroy_machine', machine: m()!.id, anyway: true }))}
        />
      </Show>
      <Show when={computer()}>
        <InlineConfirm
          label="Remove from Corra"
          kind="danger-ghost"
          danger
          class="max-md:h-10"
          detail="Signs its runner out and removes it from Corra. Its threads keep their history. To stop the runner too, run corra-runner unpair on the computer."
          onConfirm={() => run(() => call({ op: 'remove_machine', machine: m()!.id }))}
        />
      </Show>
    </div>
  )
}

function ComputerSettings(props: { m: Machine; act: Action }) {
  const set = (patch: { use_hub_logins?: boolean; apply_setup?: boolean }) =>
    props.act.run(() => call({ op: 'update_machine', machine: props.m.id, ...patch }))
  const row = (name: string, about: string, on: () => boolean, change: (on: boolean) => void) => (
    <Row title={name} detail={about} indent>
      <Toggle label={name} on={on()} disabled={props.act.busy()} onChange={change} />
    </Row>
  )
  return (
    <>
      {row(
        "Use the hub's agent logins",
        "Off uses this computer's own logins.",
        () => props.m.use_hub_logins,
        (v) => void set({ use_hub_logins: v }),
      )}
      {row(
        "Apply Corra's setup on this computer",
        "Projects' setup scripts and the shared skills. A script an agent changed waits here until you run it. Off, Corra still clones a project's repos with the tools they name themselves, and downloads an agent you start here that's missing.",
        () => props.m.apply_setup,
        (v) => void set({ apply_setup: v }),
      )}
      <Setting name="Name">
        <NameField label="Computer name" name={props.m.name} save={(name) => call({ op: 'update_machine', machine: props.m.id, name })} />
      </Setting>
    </>
  )
}

function PairComputer() {
  const [pairing, setPairing] = createSignal<PairingCode | null>(null)
  const start = useAction()
  const startPair = () => void start.run(async () => setPairing(await createPairingCode()))
  createEffect(
    on(route, (r) => {
      if (r.kind !== 'settings' || !r.pair) return
      replaceRoute({ kind: 'settings', page: r.page })
      if (!pairing()) startPair()
    }),
  )
  const computers = () => Object.values(state.machines).filter((m) => paired(m.provider) && m.status !== 'destroyed').length
  createEffect(on(computers, (now, before) => before !== undefined && now > before && setPairing(null)))
  return (
    <div>
      <Show when={pairing()} fallback={<AddRow label="Pair a computer" disabled={start.busy()} onClick={startPair} />}>
        {(p) => <PairingPanel code={p()} busy={start.busy()} onNew={startPair} onDone={() => setPairing(null)} onError={start.fail} />}
      </Show>
      <Show when={start.error()}>
        {(text) => (
          <p role="alert" class="px-4 pb-3 text-[12.5px] text-bad">
            <Told text={text()} />
          </p>
        )}
      </Show>
    </div>
  )
}

function PairingPanel(props: { code: PairingCode; busy: boolean; onNew: () => void; onDone: () => void; onError: (e: string) => void }) {
  const [copied, setCopied] = createSignal(false)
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
    <div class="bg-panel">
      <Row
        title="Pair a computer"
        detail="Paste this in a terminal on your Linux computer. It downloads Corra's runner, pairs the computer and keeps it running in the background. It works once, within 10 minutes."
      >
        <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy} onClick={props.onNew}>
          New command
        </Btn>
        <Btn small class="max-md:h-10" onClick={props.onDone}>
          Done
        </Btn>
      </Row>
      <div class="flex items-center gap-2 px-4 pb-3">
        <code class={`min-w-0 flex-1 overflow-x-auto ${code}`}>{props.code.command}</code>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => void copy()}>
          <Show when={copied()} fallback={<Copy size={13} />}>
            <Check size={13} class="text-ok" />
          </Show>
          {copied() ? 'Copied' : 'Copy'}
        </Btn>
      </div>
    </div>
  )
}

function Running(props: { settings: HubSettings }) {
  const [error, setError] = createSignal('')
  const limit = (label: string, saved: () => number, usual: number[], text: (n: number) => string, unit: string, key: LimitKey) => (
    <Pick<number>
      label={label}
      shown={text(saved())}
      choices={withCurrent(usual, saved()).map((n) => ({ label: text(n), value: n }))}
      other={{
        unit,
        start: String(saved()),
        read: (raw) => wholeNumber(raw, 1, 100),
        wrong: `${label} must be between 1 and 100.`,
      }}
      save={(n) => updateSettings(key === 'total' ? { max_temporary_machines_total: n } : { max_temporary_machines_per_project: n })}
      onError={setError}
    />
  )
  return (
    <Section title="Sleep and limits">
      <Card>
        <Setting
          name="Sleep when idle"
          about="A cloud machine with nothing running sleeps after this long and keeps its disk. One waiting on an answer gets at least an hour, and one awake only to compact gets 2 minutes. The Android phone follows this too."
        >
          <Pick<number>
            label="Sleep when idle"
            shown={minutesText(props.settings.idle_minutes)}
            choices={withCurrent([5, 15, 30, 60, 120], props.settings.idle_minutes).map((n) => ({ label: minutesText(n), value: n }))}
            other={{
              unit: 'minutes',
              start: String(props.settings.idle_minutes),
              read: (raw) => wholeNumber(raw, 1, 1440),
              wrong: 'A whole number of minutes from 1 to 1440 (24 hours).',
            }}
            save={(n) => updateSettings({ idle_minutes: n })}
            onError={setError}
          />
        </Setting>
        <Setting
          name="Temporary machines"
          about="Each fresh thread runs on its own temporary cloud machine. These are the most that can run at once, for one project and for the whole hub."
        >
          {limit(
            'Temporary machines per project',
            () => props.settings.max_temporary_machines_per_project,
            [1, 2, 3, 5, 10],
            (n) => `${n} a project`,
            'a project',
            'project',
          )}
          {limit(
            'Temporary machines in total',
            () => props.settings.max_temporary_machines_total,
            [3, 6, 10, 20],
            (n) => `${n} in all`,
            'in all',
            'total',
          )}
        </Setting>
        <Show when={HOSTS.some((h) => hasSecret(h.key))}>
          <Setting
            name="Servers agents rent"
            about="An agent can rent a server by the hour for long, heavy work, without asking. Each is deleted when its time is up, or an hour after its last thread is settled. At Hetzner the limit is in euros."
          >
            <Pick<number>
              label="Servers agents rent at once"
              shown={props.settings.max_rented_servers ? `${props.settings.max_rented_servers} at once` : 'Off'}
              choices={[
                { label: 'Off', value: 0 },
                ...withCurrent([1, 2, 3, 5], props.settings.max_rented_servers).map((n) => ({ label: `${n} at once`, value: n })),
              ]}
              save={(n) => updateSettings({ max_rented_servers: n })}
              onError={setError}
            />
            <Show when={props.settings.max_rented_servers}>
              <Pick<number>
                label="The most one server may cost"
                shown={`up to $${props.settings.max_rental_cost} each`}
                choices={withCurrent([10, 25, 50, 100, 200], props.settings.max_rental_cost).map((n) => ({
                  label: `up to $${n} each`,
                  value: n,
                }))}
                other={{
                  unit: 'dollars each',
                  start: String(props.settings.max_rental_cost),
                  read: (raw) => wholeNumber(raw, 1, 10_000),
                  wrong: 'A whole amount from 1 to 10,000.',
                }}
                save={(n) => updateSettings({ max_rental_cost: n })}
                onError={setError}
              />
            </Show>
          </Setting>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

type LimitKey = 'project' | 'total'

function Phone(props: { settings: HubSettings }) {
  const { run, busy, error, fail } = useAction()
  const [open, setOpen] = createSignal(false)
  const on = () => props.settings.phone
  const size = () => props.settings.phone_size
  const provider = () => providerOf(state.phone?.provider)
  const missing = () => !on() && provider()?.connected === false
  const machine = () => Object.values(state.machines).find((m) => isPhone(m) && m.status !== 'destroyed')
  const sizeText = (s: string) => sizeLabel(s) ?? s
  const standing = (): JSX.Element => {
    if (!on()) return <Dot tone="off" text="Off" />
    const m = machine()
    return m ? <Dot tone={machineLook(m).tone} text={machineLook(m).word} /> : <Dot tone="off" text="On" />
  }
  return (
    <Fold
      icon={<Smartphone size={16} />}
      name="Android phone"
      detail={on() ? [provider()?.label, sizeText(size())].filter(Boolean).join(' · ') : undefined}
      value={standing()}
      problem={error()}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <p class={panelText}>One Android 14 phone for the whole hub. Threads get the phone tools while it's on.</p>
      <Show
        when={on()}
        fallback={
          <div class="flex flex-wrap items-center gap-3 px-4 py-3 sm:pl-[var(--indent,1rem)]">
            <Btn
              small
              kind="primary"
              class="max-md:h-10"
              disabled={busy() || missing()}
              onClick={() => void run(() => updateSettings({ phone: true }))}
            >
              Turn on
            </Btn>
            <Show when={missing()}>
              <span class="text-[12.5px] text-mute">
                It runs on {provider()?.label}: add its key in{' '}
                <a href={href({ kind: 'settings', page: 'accounts' })} class="text-ink underline decoration-line underline-offset-2">
                  Accounts
                </a>{' '}
                first.
              </span>
            </Show>
          </div>
        }
      >
        <Setting name="Size" about="A new size applies the next time the phone wakes, and keeps its apps.">
          <Pick<string>
            label="The phone's size"
            shown={sizeText(size())}
            choices={(state.phone?.sizes ?? []).map((s) => ({ label: sizeText(s), value: s }))}
            save={(s) => updateSettings({ phone_size: s })}
            onError={fail}
          />
        </Setting>
        <div class="px-4 py-3 sm:pl-[var(--indent,1rem)]">
          <InlineConfirm
            label="Turn off"
            confirmLabel="Turn off and delete it"
            danger
            kind="danger-ghost"
            class="-ml-2.5 max-md:h-10"
            detail="Deletes the phone machine and its apps."
            onConfirm={() => run(() => updateSettings({ phone: false }))}
          />
        </div>
      </Show>
    </Fold>
  )
}
