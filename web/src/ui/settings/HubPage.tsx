import { For, Match, Show, Switch, createEffect, createResource, createSignal, on, onCleanup } from 'solid-js'
import Smartphone from '~glyph/device-mobile'
import Tablet from '~glyph/device-tablet'
import Laptop from '~glyph/laptop'
import MonitorSmartphone from '~glyph/devices'
import Server from '~glyph/hard-drives'
import { renderSVG } from 'uqr'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { hubAround, hubConfigured, hubConnected, localConnected, thisComputer } from '../../lib/state'
import { hubOrigin, newPairingCode, signOut } from '../../lib/auth'
import { openHubSetup } from '../../lib/connect'
import { autoPairError, pairThisComputer, pairing as autoPairing } from '../../lib/pair'
import { agoText } from '../../lib/format'
import { desktop } from '../../lib/bridge'
import type { DeviceForm } from '../../proto/DeviceForm'
import type { SignInMethod } from '../../proto/SignInMethod'
import type { SignedIn } from '../../proto/SignedIn'
import type { Tone } from '../../lib/status'
import { AddRow, Btn, InlineConfirm } from '../controls'
import { Card, Fold, Line, Page, Problem, Section } from '../kit'
import { Updates } from './Updates'
import { Dot } from '../status'
import { errorText, useAction } from '../../lib/action'

export function HubPage() {
  return (
    <Page title="Hub">
      <Show when={hubConfigured() && !hubConnected()}>
        <p class="text-[13px] text-mute">The hub isn't answering. Corra keeps trying to reach it.</p>
      </Show>
      <Show when={hubAround() || desktop()}>
        <Updates />
      </Show>
      <Show when={desktop()}>
        <DesktopApp />
      </Show>
      <Show when={hubAround()}>
        <Devices />
      </Show>
    </Page>
  )
}

const METHODS: Record<SignInMethod, string> = {
  key: 'Signed in with the key',
  pair: 'Paired with a code',
  cli: 'Added on the hub',
}

function DeviceIcon(props: { form: DeviceForm | null }) {
  return (
    <Switch fallback={<MonitorSmartphone size={16} />}>
      <Match when={props.form === 'phone'}>
        <Smartphone size={16} />
      </Match>
      <Match when={props.form === 'tablet'}>
        <Tablet size={16} />
      </Match>
      <Match when={props.form === 'desktop'}>
        <Laptop size={16} />
      </Match>
    </Switch>
  )
}

function Devices() {
  const [code, setCode] = createSignal('')
  const { run, error } = useAction()
  const sessions = createKept(
    'devices',
    () => ({}),
    () => call({ op: 'sessions' }),
    { when: hubConnected },
  )
  createEffect(() => {
    if (!code()) return
    const every = window.setInterval(() => hubConnected() && void sessions.ask(), 5000)
    onCleanup(() => clearInterval(every))
  })
  createEffect(
    on(
      () => sessions.value()?.length,
      (now, before) => code() && before !== undefined && now !== undefined && now > before && setCode(''),
    ),
  )
  const list = () => [...(sessions.value() ?? [])].sort((a, b) => Number(b.current) - Number(a.current))
  const addDevice = () => run(async () => setCode(await newPairingCode()))
  const end = (s: SignedIn) =>
    run(async () => {
      if (s.current) {
        await signOut()
        location.reload()
        return
      }
      await call({ op: 'revoke_session', session: s.id })
      await sessions.ask()
    })
  return (
    <Section title="Signed-in devices">
      <Card>
        <For
          each={list()}
          fallback={
            <p class="px-4 py-3 text-[13px] text-mute">
              {sessions.value() ? 'No signed-in devices.' : sessions.error() ? errorText(sessions.error()) : 'Loading…'}
            </p>
          }
        >
          {(s) => <Device s={s} onEnd={() => end(s)} />}
        </For>
        <Show when={code()} fallback={<AddRow label="Add a device" onClick={() => void addDevice()} />}>
          <div class="flex flex-wrap items-center gap-4 bg-panel px-4 py-4">
            <div
              class="size-36 shrink-0 rounded-lg bg-white p-2 text-black [&_svg]:size-full"
              innerHTML={renderSVG(`${hubOrigin() || location.origin}/#/pair/${code()}`, { border: 0, pixelSize: 6 })}
            />
            <div class="min-w-0 flex-1 basis-56">
              <div class="text-[13.5px] font-medium">Add a device</div>
              <p class="mt-1 text-[12.5px] text-mute">
                Scan this with the phone's camera, or open Corra on it, choose Use a pairing code and type the code. It works once, within
                10 minutes.
              </p>
              <div class="num mt-2.5 font-mono text-[18px] tracking-[0.3em]">{code()}</div>
              <Btn small class="mt-2 max-md:h-10" onClick={() => (setCode(''), void sessions.ask())}>
                Done
              </Btn>
            </div>
          </div>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function Device(props: { s: SignedIn; onEnd: () => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false)
  const s = () => props.s
  return (
    <Fold
      icon={<DeviceIcon form={s().form} />}
      name={s().title}
      value={s().current ? 'This device' : s().used ? `Used ${agoText(s().used!)}` : 'Not used yet'}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <div class="px-4 py-3 text-[12.5px] text-mute sm:pl-[var(--indent,1rem)]">
        <p>
          {METHODS[s().method]} {agoText(s().created)}. {s().push ? 'Gets notifications.' : "Doesn't get notifications."}
        </p>
        <div class="mt-2">
          <InlineConfirm
            label="Sign out"
            danger
            kind="danger-ghost"
            class="-ml-2.5 max-md:h-10"
            detail={
              s().current
                ? 'This device signs out of the hub and stops getting its notifications. Its projects and threads stay.'
                : 'Signs this device out of the hub and ends its notifications.'
            }
            onConfirm={props.onEnd}
          />
        </div>
      </div>
    </Fold>
  )
}

type RunnerRow =
  | { kind: 'stopped'; installed: boolean }
  | { kind: 'pairing' }
  | { kind: 'running' }
  | { kind: 'paired' }
  | { kind: 'unpaired' }
  | { kind: 'elsewhere'; hub: string }

function runnerStatus(r: RunnerRow): { tone: Tone; text: string } {
  switch (r.kind) {
    case 'stopped':
      return { tone: 'off', text: r.installed ? 'Stopped' : 'Not running' }
    case 'pairing':
      return { tone: 'off', text: 'Pairing with this hub…' }
    case 'running':
      return { tone: 'ok', text: 'Running on this computer' }
    case 'paired':
      return { tone: 'ok', text: 'Running · paired with this hub' }
    case 'unpaired':
      return { tone: 'warn', text: 'Running offline · not paired with this hub' }
    case 'elsewhere':
      return { tone: 'warn', text: `Running · paired with ${r.hub}` }
  }
}

function DesktopApp() {
  const d = desktop()!
  const [activeHub] = createResource(() => d.hubs.active().catch(() => null))
  const [runner, { refetch: refetchRunner }] = createResource(() => d.runner.status().catch(() => null))
  const [error, setError] = createSignal('')
  const runnerAct = useAction(setError)
  const pairing = useAction(setError)
  const runnerBusy = runnerAct.busy

  const runnerAction = (f: () => Promise<unknown>) =>
    runnerAct.run(async () => {
      await f()
      await refetchRunner()
    })

  const row = (): RunnerRow => {
    if (pairing.busy() || autoPairing()) return { kind: 'pairing' }
    if (!localConnected()) return { kind: 'stopped', installed: !!runner()?.installed }
    const link = thisComputer()
    if (link.kind === 'paired') return { kind: 'paired' }
    if (!activeHub() || !hubConnected()) return { kind: 'running' }
    if (link.kind === 'unpaired') return { kind: 'unpaired' }
    if (link.kind === 'elsewhere') return { kind: 'elsewhere', hub: link.hub }
    return { kind: 'running' }
  }

  const pair = async () => {
    const hub = activeHub()
    if (!hub || pairing.busy()) return
    await pairing.run(async () => {
      try {
        await pairThisComputer(d, hub.url)
      } finally {
        await refetchRunner()
      }
    })
  }

  const runnerProblems = () => [runner()?.problem, autoPairError()].filter((p): p is string => !!p)

  return (
    <Section title="Desktop app">
      <Card>
        <Line
          icon={<Server size={16} />}
          name="Hub address"
          detail={<span class="font-mono text-[12px]">{activeHub()?.url ?? 'Not connected to a hub'}</span>}
        >
          <Btn small class="max-md:h-10" onClick={() => openHubSetup()}>
            {activeHub() ? 'Change hub' : 'Connect to a hub'}
          </Btn>
        </Line>
        <Line icon={<Laptop size={16} />} name="Local runner" detail={<Dot {...runnerStatus(row())} />}>
          <Switch>
            <Match when={row().kind === 'stopped'}>
              <Btn small class="max-md:h-10" disabled={runnerBusy()} onClick={() => void runnerAction(() => d.runner.start())}>
                {runnerBusy() ? 'Starting…' : 'Start'}
              </Btn>
            </Match>
            <Match when={row().kind === 'unpaired' || row().kind === 'pairing'}>
              <Btn
                small
                kind="primary"
                class="max-md:h-10"
                disabled={row().kind === 'pairing'}
                title="Connect this computer to the hub so its threads show on your other devices"
                onClick={() => void pair()}
              >
                {row().kind === 'pairing' ? 'Pairing…' : 'Pair this computer'}
              </Btn>
            </Match>
            <Match when={row().kind === 'elsewhere'}>
              <InlineConfirm
                label="Pair with this hub"
                kind="plain"
                confirmLabel="Move it here"
                detail="Moves this computer’s runner from its current hub to this one."
                onConfirm={pair}
              />
            </Match>
            <Match when={runner()?.installed}>
              <Btn small class="max-md:h-10" disabled={runnerBusy()} onClick={() => void runnerAction(() => d.runner.restart())}>
                {runnerBusy() ? 'Restarting…' : 'Restart'}
              </Btn>
            </Match>
          </Switch>
        </Line>
      </Card>
      <Problem text={[...runnerProblems(), error()].filter(Boolean).join(' ')} />
    </Section>
  )
}
