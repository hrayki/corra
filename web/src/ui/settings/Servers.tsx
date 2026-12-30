import { For, Match, Show, Switch, createEffect, createMemo, createSignal, type JSX } from 'solid-js'
import Check from 'lucide-solid/icons/check'
import Copy from '~glyph/copy-simple'
import HardDrive from '~glyph/hard-drives'
import { hubConnected, state } from '../../lib/state'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { errorText, useAction } from '../../lib/action'
import { cpuLabel } from '../../lib/catalog'
import { clock } from '../../lib/format'
import { HOSTS, anHour, costAtMost, costSoFar, hostKey, money, shortList, usualPlan, type Host } from '../../lib/hosts'
import { machineLook } from '../../lib/machines'
import { now } from '../../lib/now'
import { href } from '../../lib/route'
import type { Machine } from '../../proto/Machine'
import type { Server } from '../../proto/Server'
import type { ServerLine } from '../../proto/ServerLine'
import type { ServerPlan } from '../../proto/ServerPlan'
import { AddRow, Btn, InlineConfirm, inputClass, takesFocus } from '../controls'
import { ProviderIcon } from '../icons'
import { Card, Fold, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { ExtLink } from '../SignInCode'
import { code, hasSecret, listed, panelText, refreshKeys, secretsKnown } from './shared'

const gb = (mb: number) => Math.round(mb / 1024)

const onServer = (s: Server): Machine[] =>
  Object.values(state.machines).filter((m) => m.provider === 'server' && m.kind === s.id && m.status !== 'destroyed')

const machineProject = (m: Machine) => (m.project ? state.projects[m.project]?.name : undefined) ?? m.name

const machineThread = (m: Machine) => (m.ephemeral ? Object.values(state.threads).find((t) => t.machine === m.id)?.title : undefined)

export function Servers() {
  const [adding, setAdding] = createSignal(false)
  const [error, setError] = createSignal('')
  const ids = createMemo(() => state.servers.map((s) => s.id))
  return (
    <Section title="Your servers" hint="Each project gets its own machine on one, and they share its CPU, memory and disk.">
      <Card>
        <For each={ids()}>{(id) => <Show when={state.servers.find((s) => s.id === id)}>{(s) => <OneServer server={s()} />}</Show>}</For>
        <Show when={adding()} fallback={<AddRow label="Add a server" disabled={!hubConnected()} onClick={() => setAdding(true)} />}>
          <Add done={() => setAdding(false)} onError={setError} />
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function standing(s: Server): JSX.Element {
  if (s.leaving) return <Dot tone="accent" text="Being deleted" />
  if (s.connected) return <Dot tone="ok" text="Connected" />
  if (s.problem) return <Dot tone="bad" text="Didn't start" />
  if (!s.joined) return <Dot tone="accent" text="Setting up" />
  return <Dot tone="off" text="Not connected" />
}

function OneServer(props: { server: Server }) {
  const [open, setOpen] = createSignal(false)
  const [name, setName] = createSignal('')
  const rename = useAction()
  const remove = useAction()
  const machines = () => onServer(props.server)
  const renter = () => props.server.by_agent
  const facts = () => {
    const f = props.server.facts
    const r = props.server.rented
    const left = renter()
    if (props.server.leaving) return r?.label
    if (left) return `${costSoFar(props.server, now())} · until ${clock(left.ends_at)}`
    return [f && `${gb(f.disk_free_mb)} GB free`, r && `${money(r.monthly, r.currency)} a month`].filter(Boolean).join(' · ')
  }
  const thread = () => (renter()?.thread ? state.threads[renter()!.thread!] : undefined)
  const size = () => {
    const f = props.server.facts
    return f && `${cpuLabel(f.cpus)}, ${gb(f.memory_mb + 512)} GB of memory, ${gb(f.disk_mb)} GB of disk`
  }
  const about = () => {
    const r = props.server.rented
    const price = r && (renter() ? anHour(r.hourly, r.currency) : `${money(r.monthly, r.currency)} a month`)
    return [props.server.facts?.os, r && `${r.label} ${r.plan} in ${r.region}`, price].filter(Boolean).join(' · ')
  }
  const low = () => {
    const f = props.server.facts
    return !!f && f.disk_free_mb < Math.min(10 * 1024, f.disk_mb / 10)
  }
  const gone = () => {
    if (props.server.leaving)
      return `Corra stops checking whether ${props.server.rented?.label} deleted it. Look in its console, because one that's still there keeps costing money.`
    const names = [...new Set(machines().map(machineProject))]
    const files = names.length ? `Deletes the machines of ${listed(names)} with their files.` : 'It has no machines.'
    if (props.server.rented) return `${files} The server itself is deleted at ${props.server.rented.label}, which ends its bill.`
    if (props.server.connected) return `${files} Corra is removed from the server; the rest of it stays as it is.`
    return `${files} It isn't connected, so Corra stays installed there until you run /usr/local/libexec/corra/corra-runner server leave on it.`
  }
  const ending = () => {
    if (props.server.leaving) return { title: 'Stop waiting for it', label: 'Forget', confirm: 'Forget server' }
    if (props.server.rented) return { title: 'Delete this server', label: 'Delete', confirm: 'Delete server' }
    return { title: 'Remove this server', label: 'Remove', confirm: 'Remove server' }
  }
  const saveName = async () => {
    const next = name().trim()
    if (!next || next === props.server.name) return
    await rename.run(() => call({ op: 'rename_server', server: props.server.id, name: next }))
  }
  const saved = createMemo(() => props.server.name)
  createEffect(() => setName(saved()))
  return (
    <Fold
      icon={
        <Show when={props.server.rented} fallback={<HardDrive size={16} />}>
          {(r) => <ProviderIcon provider={r().from} size={16} />}
        </Show>
      }
      name={props.server.name}
      detail={facts() || undefined}
      value={standing(props.server)}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <Show when={props.server.problem}>{(p) => <p class={props.server.leaving ? panelText : `${panelText} text-bad!`}>{p()}</p>}</Show>
      <Show when={!props.server.leaving && renter()}>
        <p class={panelText}>
          Rented by{' '}
          <Show when={thread()} fallback="an agent">
            {(t) => (
              <a href={href({ kind: 'thread', id: t().id })} class="text-ink underline decoration-line underline-offset-2">
                {t().title}
              </a>
            )}
          </Show>
          . It's deleted {clock(renter()!.ends_at)}, or an hour after the last open thread on it is settled. It has cost{' '}
          {costSoFar(props.server, now())} so far, {costAtMost(props.server)} at most.
        </p>
      </Show>
      <Show when={low()}>
        <p class={`${panelText} text-warn`}>
          Its disk is almost full. Delete old build files in a project, or a machine you no longer need.
        </p>
      </Show>
      <For
        each={machines()}
        fallback={
          <Show when={!props.server.leaving && !(renter() && props.server.joined)}>
            <p class={panelText}>
              {props.server.joined
                ? 'Nothing runs here yet. Pick this server on a project’s page, or when you make a project.'
                : 'It starts, installs Corra and connects by itself, which takes a few minutes.'}
            </p>
          </Show>
        }
      >
        {(m) => (
          <Row indent title={machineProject(m)} detail={machineThread(m)}>
            <Dot tone={machineLook(m).tone} text={machineLook(m).word} />
          </Row>
        )}
      </For>
      <Show when={size()}>{(text) => <Row indent title={text()} detail={about()} />}</Show>
      <Show when={!props.server.leaving}>
        <Row indent title="Name">
          <input
            data-ui="input"
            class={`${inputClass} w-48 max-md:h-10`}
            aria-label="Server name"
            maxLength={60}
            value={name()}
            onInput={(e) => setName(e.currentTarget.value)}
            onBlur={() => void saveName()}
            onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
          />
        </Row>
      </Show>
      <Row indent title={ending().title}>
        <InlineConfirm
          label={ending().label}
          confirmLabel={ending().confirm}
          danger
          kind="danger-ghost"
          class="max-md:h-10"
          detail={gone()}
          onConfirm={() => remove.run(() => call({ op: 'remove_server', server: props.server.id, forget: !!props.server.leaving }))}
        />
      </Row>
      <Show when={rename.error() || remove.error()}>{(text) => <p class={`${panelText} text-bad!`}>{text()}</p>}</Show>
    </Fold>
  )
}

type Where = 'own' | Host

function Add(props: { done: () => void; onError: (e: string) => void }) {
  const [where, setWhere] = createSignal<Where>(HOSTS.find((h) => hasSecret(h.key)) ?? 'own')
  const tab = (to: Where, label: string, icon: JSX.Element) => (
    <button
      data-ui="button"
      type="button"
      role="radio"
      aria-checked={where() === to}
      class="flex h-8 items-center gap-2 rounded-lg px-2.5 text-[13px] font-medium max-md:h-11"
      classList={{ 'bg-ink/[0.08] text-ink': where() === to, 'text-mute hover:text-ink': where() !== to }}
      onClick={() => setWhere(to)}
    >
      {icon}
      {label}
    </button>
  )
  return (
    <div>
      <div class="flex items-start gap-2 p-2">
        <div role="radiogroup" aria-label="Where the server is" class="flex min-w-0 flex-1 flex-wrap gap-1">
          {tab('own', 'One you have', <HardDrive size={15} />)}
          <For each={HOSTS}>{(h) => tab(h, h.label, <ProviderIcon provider={h.id} size={14} />)}</For>
        </div>
        <Btn small kind="ghost" class="h-8 max-md:h-11" onClick={props.done}>
          Cancel
        </Btn>
      </div>
      <Show when={where()} keyed>
        {(to) => (to === 'own' ? <Line onError={props.onError} /> : <FromHost host={to} done={props.done} />)}
      </Show>
    </div>
  )
}

const part = 'border-t border-line px-4 py-3'

function Line(props: { onError: (e: string) => void }) {
  const [line, setLine] = createSignal<ServerLine>()
  const [copied, setCopied] = createSignal(false)
  const get = useAction((e) => props.onError(e))
  void get.run(async () => setLine(await call({ op: 'add_server' })))
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(line()?.line ?? '')
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      props.onError("Couldn't copy it. Select the line and copy it by hand.")
    }
  }
  return (
    <div class={part}>
      <p class="text-[13px]">Paste this on it as root. It shows up here in a minute or two.</p>
      <div class="mt-2.5 flex items-center gap-2">
        <code class={`min-w-0 flex-1 overflow-x-auto py-1.5 ${code}`}>{line()?.line ?? '\u00a0'}</code>
        <Btn class="max-md:h-11" disabled={!line()} onClick={() => void copy()}>
          <Show when={copied()} fallback={<Copy size={13} />}>
            <Check size={13} class="text-ok" />
          </Show>
          {copied() ? 'Copied' : 'Copy'}
        </Btn>
      </div>
      <p class="mt-2.5 text-[12.5px] text-mute">
        Works once, for 30 minutes. Needs 2 GB of memory and Ubuntu 22.04, Debian 12, Fedora, AlmaLinux 9 or newer. Agents share its Linux
        kernel, so don't use a server that holds something precious.
      </p>
    </div>
  )
}

function FromHost(props: { host: Host; done: () => void }) {
  return (
    <Switch fallback={<p class={`${part} text-[12.5px] text-mute`}>Checking for a key…</p>}>
      <Match when={hasSecret(props.host.key)}>
        <Rent host={props.host} done={props.done} />
      </Match>
      <Match when={secretsKnown()}>
        <Key host={props.host} />
      </Match>
    </Switch>
  )
}

function Key(props: { host: Host }) {
  const [value, setValue] = createSignal('')
  const { run, busy, error } = useAction()
  const save = () =>
    run(async () => {
      await call({ op: 'set_secret', name: props.host.key, value: value() })
      refreshKeys()
    })
  return (
    <div class={part}>
      <p class="text-[13px]">
        Paste a key to see {props.host.label}'s servers and prices. Get one from{' '}
        <ExtLink href={props.host.keysUrl} label={props.host.label} />.
      </p>
      <form
        class="mt-2.5 flex items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          if (value()) void save()
        }}
      >
        <input
          data-ui="input"
          type="password"
          autocomplete="off"
          ref={takesFocus}
          class={`${inputClass} min-w-0 flex-1 max-md:h-11`}
          placeholder={`${props.host.label} key`}
          aria-label={`${props.host.label} key`}
          value={value()}
          onInput={(e) => setValue(e.currentTarget.value)}
        />
        <Btn kind="primary" type="submit" class="max-md:h-11" disabled={!value() || busy()}>
          {busy() ? 'Checking…' : 'Continue'}
        </Btn>
      </form>
      <p class="mt-2.5 text-[12.5px] text-mute">{hostKey(props.host)?.hint}</p>
      <Show when={error()}>{(text) => <p class="mt-2.5 text-[12.5px] text-bad">{text()}</p>}</Show>
    </div>
  )
}

const freshName = (label: string) => {
  const taken = new Set(state.servers.map((s) => s.name))
  const first = `${label} server`
  if (!taken.has(first)) return first
  for (let n = 2; ; n++) if (!taken.has(`${first} ${n}`)) return `${first} ${n}`
}

function Rent(props: { host: Host; done: () => void }) {
  const offers = createKept(
    'server-offers',
    () => ({ from: props.host.id }),
    (a) => call({ op: 'server_offers', from: a.from }),
  )
  const [picked, setRegion] = createSignal('')
  const [plan, setPlan] = createSignal<string>()
  const [more, setMore] = createSignal(false)
  const { run, busy, error } = useAction()
  const ready = offers.value
  const failed = () => error() || (offers.error() && !ready() && !offers.asking() ? errorText(offers.error()) : '')
  const regions = () => ready()?.regions ?? []
  const region = () => {
    const known = (id?: string) => regions().find((r) => r.id === id || r.name === id)?.id
    const last = state.servers.findLast((s) => s.rented?.from === props.host.id)?.rented?.region
    return known(picked()) ?? known(last) ?? regions()[0]?.id
  }
  const plans = createMemo(() => (ready()?.plans ?? []).filter((p) => p.regions.includes(region() ?? '')))
  const chosen = () => plans().find((p) => p.id === plan()) ?? usualPlan(plans())
  const shown = () => (more() ? plans() : shortList(plans(), chosen()?.id))
  const rent = async () => {
    const p = chosen()
    const at = region()
    if (!p || !at) return
    const ok = await run(() => call({ op: 'rent_server', from: props.host.id, region: at, plan: p.id, name: freshName(props.host.label) }))
    if (ok) props.done()
  }
  return (
    <div class="divide-y divide-line border-t border-line">
      <Show
        when={ready()}
        fallback={
          <div class="flex min-h-80 items-center justify-center gap-3 px-4 py-3 text-[12.5px] text-mute">
            <Show when={failed()} fallback={`Asking ${props.host.label} what it has…`}>
              <span class="text-bad">{failed()}</span>
              <Btn small class="max-md:h-11" onClick={() => void offers.ask()}>
                Try again
              </Btn>
            </Show>
          </div>
        }
      >
        <div class="flex min-h-12 items-center justify-between gap-4 px-4 py-2">
          <span class="text-[13.5px] font-medium">Location</span>
          <select
            data-ui="input"
            class={`${inputClass} min-w-0 max-md:h-11`}
            aria-label="Location"
            onChange={(e) => setRegion(e.currentTarget.value)}
          >
            <For each={regions()}>
              {(r) => (
                <option value={r.id} selected={r.id === region()}>
                  {r.name}
                </option>
              )}
            </For>
          </select>
        </div>
        <div role="radiogroup" aria-label="Size" class="py-1.5">
          <For
            each={shown()}
            fallback={<p class="px-4 py-2 text-[12.5px] text-mute">Nothing big enough is in stock here now. Try another location.</p>}
          >
            {(p) => <PlanLine plan={p} on={chosen()?.id === p.id} pick={() => setPlan(p.id)} />}
          </For>
          <Show when={plans().length > shown().length}>
            <button
              data-ui="button"
              type="button"
              class="py-1.5 pr-4 pl-11 text-[12.5px] text-mute hover:text-ink max-md:min-h-11"
              onClick={() => setMore(true)}
            >
              Show all {plans().length} sizes
            </button>
          </Show>
        </div>
        <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2.5 px-4 py-3">
          <p class="min-w-0 flex-1 basis-56 text-[12.5px] text-mute">
            {props.host.label} bills you until you delete it here, even while its machines sleep.
          </p>
          <Btn kind="primary" class="max-md:h-11 max-sm:w-full" disabled={!chosen() || busy()} onClick={() => void rent()}>
            {busy() ? 'Renting…' : chosen() ? `Rent for ${money(chosen()!.monthly, chosen()!.currency)} a month` : 'Rent'}
          </Btn>
          <Show when={error()}>{(text) => <p class="basis-full text-[12.5px] text-bad">{text()}</p>}</Show>
        </div>
      </Show>
    </div>
  )
}

const amount = (n: number | string, unit: string) => (
  <span class="tabular-nums">
    {n} <span class="text-mute">{unit}</span>
  </span>
)

function PlanLine(props: { plan: ServerPlan; on: boolean; pick: () => void }) {
  const p = () => props.plan
  const cpus = () => amount(p().cpus, p().cpus === 1 ? 'CPU' : 'CPUs')
  const memory = () => amount(Math.round(p().memory_gb * 10) / 10, 'GB memory')
  const disk = () => amount(p().disk_gb.toLocaleString('en-US'), 'GB disk')
  return (
    <label
      class="grid cursor-pointer grid-cols-[1rem_1fr_auto] items-center gap-x-3 px-4 py-1.5 text-[13px] max-md:min-h-13 sm:grid-cols-[1rem_3.75rem_6.75rem_6.75rem_1fr_auto]"
      classList={{ 'bg-ink/[0.05]': props.on, 'hover:bg-ink/[0.025]': !props.on }}
    >
      <input
        data-ui="input"
        type="radio"
        name="plan"
        class="size-4 accent-[var(--accent)]"
        checked={props.on}
        onChange={() => props.pick()}
      />
      <span class="max-sm:hidden">{cpus()}</span>
      <span class="max-sm:hidden">{memory()}</span>
      <span class="max-sm:hidden">{disk()}</span>
      <span class="truncate text-[12.5px] text-mute max-sm:hidden">{p().name}</span>
      <span class="min-w-0 leading-snug sm:hidden">
        {cpus()}, {memory()}
        <span class="block [overflow-wrap:anywhere]">
          {disk()} <span class="text-mute">· {p().name}</span>
        </span>
      </span>
      <span class="text-right tabular-nums">
        {money(p().monthly, p().currency)} <span class="text-mute">a month</span>
      </span>
    </label>
  )
}
