import { For, Show, createEffect, createMemo, createSignal, type JSX } from 'solid-js'
import Check from 'lucide-solid/icons/check'
import Copy from '~glyph/copy-simple'
import HardDrive from '~glyph/hard-drives'
import { hubConnected, state } from '../../lib/state'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { errorText, useAction } from '../../lib/action'
import { cpuLabel, providerOf } from '../../lib/catalog'
import { href } from '../../lib/route'
import { machineLook } from '../../lib/machines'
import type { Machine } from '../../proto/Machine'
import type { Server } from '../../proto/Server'
import type { ServerLine } from '../../proto/ServerLine'
import type { ServerPlan } from '../../proto/ServerPlan'
import { AddRow, Btn, InlineConfirm, inputClass } from '../controls'
import { Card, Fold, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { code, listed, panelText } from './shared'

const gb = (mb: number) => Math.round(mb / 1024)
const money = (n: number, currency: string) =>
  new Intl.NumberFormat('en-US', { style: 'currency', currency, maximumFractionDigits: n % 1 ? 2 : 0 }).format(n)

const HOSTS = [
  { id: 'digitalocean', label: 'DigitalOcean', key: 'digitalocean.token' },
  { id: 'hetzner', label: 'Hetzner', key: 'hetzner.token' },
]

const onServer = (s: Server): Machine[] =>
  Object.values(state.machines).filter((m) => m.provider === 'server' && m.kind === s.id && m.status !== 'destroyed')

const machineProject = (m: Machine) => (m.project ? state.projects[m.project]?.name : undefined) ?? m.name

export function Servers() {
  const [adding, setAdding] = createSignal<'line' | 'rent'>()
  const [error, setError] = createSignal('')
  const ids = createMemo(() => state.servers.map((s) => s.id))
  return (
    <Section title="Your servers">
      <Card>
        <For
          each={ids()}
          fallback={
            <Row
              icon={<HardDrive size={16} class="text-mute" />}
              title="Your own server"
              detail="Corra splits it into a separate machine for each project. They share its CPU, memory and disk, so one alone gets everything."
            />
          }
        >
          {(id) => <Show when={state.servers.find((s) => s.id === id)}>{(s) => <OneServer server={s()} />}</Show>}
        </For>
        <Show
          when={adding()}
          fallback={
            <>
              <AddRow label="Add a server you have" disabled={!hubConnected()} onClick={() => setAdding('line')} />
              <AddRow label="Rent a server" disabled={!hubConnected()} onClick={() => setAdding('rent')} />
            </>
          }
        >
          <Show when={adding() === 'line'} fallback={<Rent done={() => setAdding(undefined)} />}>
            <Line done={() => setAdding(undefined)} onError={setError} />
          </Show>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function standing(s: Server): JSX.Element {
  if (s.connected) return <Dot tone="ok" text="Connected" />
  if (s.problem) return <Dot tone="bad" text="Didn't start" />
  if (!s.joined) return <Dot tone="accent" text="Setting up, about 2 minutes" />
  return <Dot tone="off" text="Not connected" />
}

function OneServer(props: { server: Server }) {
  const [open, setOpen] = createSignal(false)
  const [name, setName] = createSignal('')
  const rename = useAction()
  const remove = useAction()
  const machines = () => onServer(props.server)
  const facts = () => {
    const f = props.server.facts
    const r = props.server.rented
    return [f && `${gb(f.disk_free_mb)} GB free`, r && `${money(r.monthly, r.currency)} a month`].filter(Boolean).join(' · ')
  }
  const size = () => {
    const f = props.server.facts
    return f && `${cpuLabel(f.cpus)}, ${gb(f.memory_mb + 512)} GB of memory, ${gb(f.disk_mb)} GB of disk`
  }
  const about = () => {
    const r = props.server.rented
    return [props.server.facts?.os, r && `${r.label} ${r.plan} in ${r.region}`].filter(Boolean).join(' · ')
  }
  const low = () => {
    const f = props.server.facts
    return !!f && f.disk_free_mb < Math.min(10 * 1024, f.disk_mb / 10)
  }
  const gone = () => {
    const names = [...new Set(machines().map(machineProject))]
    const files = names.length ? `Deletes the machines of ${listed(names)} with their files.` : 'It has no machines.'
    if (props.server.rented) return `${files} The server itself is deleted at ${props.server.rented.label}, which ends its bill.`
    if (props.server.connected) return `${files} Corra is removed from the server; the rest of it stays as it is.`
    return `${files} It isn't connected, so Corra stays installed there until you run /usr/local/libexec/corra/corra-runner server leave on it.`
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
      icon={<HardDrive size={16} />}
      name={props.server.name}
      detail={facts() || undefined}
      value={standing(props.server)}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <Show when={props.server.problem}>{(p) => <p class={`${panelText} text-bad!`}>{p()}</p>}</Show>
      <Show when={low()}>
        <p class={`${panelText} text-warn`}>
          Its disk is almost full. Delete old build files in a project, or a machine you no longer need.
        </p>
      </Show>
      <For
        each={machines()}
        fallback={
          <p class={panelText}>
            {props.server.joined
              ? 'Nothing runs here yet. Pick this server on a project’s page, or when you make a project.'
              : 'It starts, installs Corra and connects by itself.'}
          </p>
        }
      >
        {(m) => (
          <Row indent title={machineProject(m)}>
            <Dot tone={machineLook(m).tone} text={machineLook(m).word} />
          </Row>
        )}
      </For>
      <Show when={size()}>{(text) => <Row indent title={text()} detail={about()} />}</Show>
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
      <Row indent title={props.server.rented ? 'Delete this server' : 'Remove this server'}>
        <InlineConfirm
          label={props.server.rented ? 'Delete' : 'Remove'}
          confirmLabel={props.server.rented ? 'Delete server' : 'Remove server'}
          danger
          kind="danger-ghost"
          class="max-md:h-10"
          detail={gone()}
          onConfirm={() => remove.run(() => call({ op: 'remove_server', server: props.server.id }))}
        />
      </Row>
      <Show when={rename.error() || remove.error()}>{(text) => <p class={`${panelText} text-bad!`}>{text()}</p>}</Show>
    </Fold>
  )
}

function Line(props: { done: () => void; onError: (e: string) => void }) {
  const [line, setLine] = createSignal<ServerLine>()
  const [copied, setCopied] = createSignal(false)
  const get = useAction((e) => props.onError(e))
  const fetchLine = () => void get.run(async () => setLine(await call({ op: 'add_server' })))
  fetchLine()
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
    <div>
      <Row
        title="Add a server you have"
        detail="Paste this on it over SSH. It needs 2 GB of memory or more, and Ubuntu 22.04, Debian 12, AlmaLinux 9, Fedora or newer. What runs there keeps running, but agents share its Linux kernel, so don't add a server that holds something precious."
      >
        <Btn small kind="ghost" class="max-md:h-10" disabled={get.busy()} onClick={fetchLine}>
          New line
        </Btn>
        <Btn small class="max-md:h-10" onClick={props.done}>
          Done
        </Btn>
      </Row>
      <div class="flex items-center gap-2 px-4 pb-3">
        <code class={`min-w-0 flex-1 overflow-x-auto py-1.5 ${code}`}>{line()?.line ?? ' '}</code>
        <Btn small kind="ghost" class="max-md:h-10" disabled={!line()} onClick={() => void copy()}>
          <Show when={copied()} fallback={<Copy size={13} />}>
            <Check size={13} class="text-ok" />
          </Show>
          {copied() ? 'Copied' : 'Copy'}
        </Btn>
      </div>
      <p class="px-4 pb-3 text-[12.5px] text-mute">It works once, within 30 minutes. The server appears here by itself.</p>
    </div>
  )
}

const planText = (p: ServerPlan) =>
  `${money(p.monthly, p.currency)} a month · ${p.cpus} ${p.shared ? 'shared ' : ''}CPU${p.cpus === 1 ? '' : 's'}, ${p.memory_gb} GB, ${p.disk_gb} GB disk · ${p.id}`

function Rent(props: { done: () => void }) {
  const has = (key: string) => !!providerOf('server')?.credentials.find((c) => c.name === key)?.set
  const [host, setHost] = createSignal(HOSTS.find((h) => has(h.key)) ?? HOSTS[0])
  const offers = createKept(
    'server-offers',
    () => has(host().key) && { from: host().id },
    (a) => call({ op: 'server_offers', from: a.from }),
  )
  const [picked, setRegion] = createSignal('')
  const region = () => {
    const known = (id?: string) => ready()?.regions.find((r) => r.id === id || r.name === id)?.id
    return known(picked()) ?? known(state.servers.findLast((s) => s.rented?.from === host().id)?.rented?.region) ?? ''
  }
  const [plan, setPlan] = createSignal('')
  const [name, setName] = createSignal('')
  const { run, busy, error } = useAction()
  const ready = offers.value
  const failed = () => error() || (offers.error() ? errorText(offers.error()) : '')
  const plans = () => (ready()?.plans ?? []).filter((p) => p.regions.includes(region()))
  const chosen = () => plans().find((p) => p.id === plan())
  createEffect(() => {
    const all = plans()
    if (all.length && !all.some((p) => p.id === plan())) setPlan((all.find((p) => p.cpus >= 4 && p.memory_gb >= 8) ?? all[0]).id)
  })
  const rent = async () => {
    const p = chosen()
    if (!p) return
    const ok = await run(() =>
      call({ op: 'rent_server', from: host().id, region: region(), plan: p.id, name: name().trim() || `${host().label} server` }),
    )
    if (ok) props.done()
  }
  const pick = `${inputClass} min-w-0 max-md:h-10`
  return (
    <div>
      <Row
        title="Rent a server"
        detail="Corra makes it on your own account there and sets it up. It runs, and costs money, until you delete it here."
      >
        <Btn small kind="ghost" class="max-md:h-10" disabled={busy()} onClick={props.done}>
          Cancel
        </Btn>
      </Row>
      <div class="flex flex-wrap items-center gap-2 px-4 pb-3">
        <select data-ui="input" class={pick} aria-label="Rent from" onChange={(e) => setHost(HOSTS[e.currentTarget.selectedIndex])}>
          <For each={HOSTS}>{(h) => <option selected={h === host()}>{h.label}</option>}</For>
        </select>
        <Show
          when={has(host().key)}
          fallback={
            <span class="text-[12.5px] text-mute">
              Add your {host().label} key in{' '}
              <a href={href({ kind: 'settings', page: 'accounts' })} class="text-ink underline decoration-line underline-offset-2">
                Accounts
              </a>{' '}
              first.
            </span>
          }
        >
          <Show when={offers.error() && !ready() && !offers.asking()}>
            <Btn class="max-md:h-10" onClick={() => void offers.ask()}>
              Try again
            </Btn>
          </Show>
          <Show when={!offers.error() || ready() || offers.asking()}>
            <select data-ui="input" class={pick} aria-label="Region" disabled={!ready()} onChange={(e) => setRegion(e.currentTarget.value)}>
              <Show when={ready() && !region()}>
                <option value="" selected disabled>
                  Region
                </option>
              </Show>
              <For each={ready()?.regions} fallback={<option>Loading…</option>}>
                {(r) => (
                  <option value={r.id} selected={r.id === region()}>
                    {r.name}
                  </option>
                )}
              </For>
            </select>
            <select
              data-ui="input"
              class={`${pick} basis-full`}
              aria-label="Size"
              disabled={!plans().length}
              onChange={(e) => setPlan(plans()[e.currentTarget.selectedIndex]?.id ?? '')}
            >
              <For each={plans()} fallback={<option>{ready() ? 'Size' : 'Loading…'}</option>}>
                {(p) => <option selected={p.id === plan()}>{planText(p)}</option>}
              </For>
            </select>
            <input
              data-ui="input"
              class={`${pick} flex-1 basis-40`}
              aria-label="Name"
              placeholder="Name"
              maxLength={60}
              value={name()}
              onInput={(e) => setName(e.currentTarget.value)}
            />
            <Btn kind="primary" class="max-md:h-10" disabled={!chosen() || busy()} onClick={() => void rent()}>
              {busy() ? 'Renting…' : chosen() ? `Rent for ${money(chosen()!.monthly, chosen()!.currency)} a month` : 'Rent'}
            </Btn>
          </Show>
        </Show>
      </div>
      <Show when={failed()}>{(text) => <p class={`${panelText} text-bad!`}>{text()}</p>}</Show>
    </div>
  )
}
