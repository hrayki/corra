import { For, Match, Show, Switch, createMemo, createResource, createSignal } from 'solid-js'
import Smartphone from 'lucide-solid/icons/smartphone'
import Tablet from 'lucide-solid/icons/tablet'
import Laptop from 'lucide-solid/icons/laptop'
import MonitorSmartphone from 'lucide-solid/icons/monitor-smartphone'
import Server from 'lucide-solid/icons/server'
import Undo2 from 'lucide-solid/icons/undo-2'
import { renderSVG } from 'uqr'
import { call } from '../../lib/transport'
import { hubConnected, localConnected, state, thisComputer } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import { hubOrigin, newPairingCode, signOut } from '../../lib/auth'
import { openHubSetup } from '../../lib/connect'
import { autoPairError, pairThisComputer, pairing as autoPairing } from '../../lib/pair'
import { agoText, bytes } from '../../lib/format'
import { desktop } from '../../lib/bridge'
import type { DeviceForm } from '../../proto/DeviceForm'
import type { SignInMethod } from '../../proto/SignInMethod'
import type { SignedIn } from '../../proto/SignedIn'
import type { Tone } from '../../lib/status'
import { Btn } from '../controls'
import { AddRow, InlineConfirm } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { DaysField, FlashNote, useFlash } from './shared'
import { Updates } from './Updates'
import { Dot } from '../status'
import { errorText, useAction } from '../../lib/action'

export function HubPage() {
  const hubUp = () => hubConnected()
  return (
    <Page title="Hub">
      <Show when={hubUp() || desktop()}>
        <Updates />
      </Show>
      <Show when={desktop()}>
        <DesktopApp />
      </Show>
      <Show when={hubUp()}>
        <Devices />
        <Data />
        <Trash />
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

function sessionDetail(s: SignedIn): string {
  const parts = [METHODS[s.method], agoText(s.created)]
  if (s.used && !s.current) parts.push(`last used ${agoText(s.used)}`)
  if (s.push) parts.push('notifications on')
  return parts.join(' · ')
}

function Devices() {
  const [code, setCode] = createSignal('')
  const flash = useFlash()
  const { run, error, fail: setError } = useAction()
  const [sessions, { refetch }] = createResource(
    () => hubConnected(),
    (up) => (up ? call({ op: 'sessions' }) : Promise.resolve([] as SignedIn[])),
  )
  const addDevice = async () => {
    return run(async () => {
      setCode(await newPairingCode())
    })
  }
  const signOutHere = () => signOut().then(() => location.reload())
  return (
    <Section title="Devices" hint="Signing one out also ends its notifications">
      <Card>
        <For
          each={sessions() ?? []}
          fallback={<p class="px-4 py-3 text-[13px] text-mute">{sessions.loading ? 'Loading…' : 'No signed-in devices.'}</p>}
        >
          {(s) => (
            <Row
              icon={
                <IconBox>
                  <DeviceIcon form={s.form} />
                </IconBox>
              }
              title={
                <>
                  <span class="min-w-0 truncate">{s.title}</span>
                  <Show when={s.current}>
                    <span class="inline-flex shrink-0 items-center gap-1.5 rounded-md bg-ink/[0.05] px-1.5 py-0.5 text-[11.5px] font-medium">
                      <span class="size-1.5 rounded-full bg-accent" />
                      This device
                    </span>
                  </Show>
                </>
              }
              detail={sessionDetail(s)}
            >
              <InlineConfirm
                label="Sign out"
                confirmLabel="Sign out"
                danger
                class="max-md:h-10"
                detail={
                  s.current
                    ? 'This device signs out of the hub and stops getting its notifications. Its projects and threads stay.'
                    : 'Signs this device out of the hub. It stops getting the hub’s notifications.'
                }
                onConfirm={() =>
                  (s.current
                    ? signOutHere()
                    : call({ op: 'revoke_session', session: s.id })
                        .then(() => refetch())
                        .then(() => flash.flash())
                  ).catch((e) => setError(errorText(e)))
                }
              />
            </Row>
          )}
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
              <Btn small class="mt-2 max-md:h-10" onClick={() => (setCode(''), void refetch())}>
                Done
              </Btn>
            </div>
          </div>
        </Show>
      </Card>
      <div class="flex flex-wrap items-center gap-x-3">
        <FlashNote show={flash.on()} text="Signed out" />
        <Problem text={error()} />
      </div>
    </Section>
  )
}

function Data() {
  const [status] = createResource(() => call({ op: 'db_stats' }))
  const [error, setError] = createSignal('')
  return (
    <Section title="Data">
      <Card>
        <Row title="Database">
          <span class="text-mute tabular-nums">{status()?.db_bytes != null ? bytes(status()!.db_bytes!) : '…'}</span>
        </Row>
        <Row title="Empty the trash" detail="Leave blank to keep trashed threads.">
          <span class="text-mute">after</span>
          <DaysField
            label="Empty the trash after days"
            saved={state.settings?.retention_days ?? null}
            invalid="A whole number of days, or blank to keep them."
            save={(v) => updateSettings({ retention_days: v })}
            onError={setError}
          />
          <span class="text-mute">days</span>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function Trash() {
  const threads = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => t.hidden_at)
      .sort((a, b) => (b.hidden_at ?? 0) - (a.hidden_at ?? 0)),
  )
  const [error, setError] = createSignal('')
  const flash = useFlash()
  const [flashText, setFlashText] = createSignal('Restored')
  const act = (p: Promise<unknown>, text: string) =>
    p
      .then(() => {
        setFlashText(text)
        flash.flash()
      })
      .catch((e) => setError(errorText(e)))
  const count = () => threads().length
  return (
    <Section title="Trash" hint={count() ? `${count()} ${count() === 1 ? 'thread' : 'threads'}` : undefined}>
      <Card>
        <For each={threads()} fallback={<p class="px-4 py-3 text-[13px] text-mute">The trash is empty.</p>}>
          {(t) => (
            <Row
              title={<span class="min-w-0 truncate">{t.title}</span>}
              detail={`${state.projects[t.project]?.name ?? 'No project'} · trashed ${agoText(t.hidden_at!)}`}
            >
              <Btn
                small
                class="max-md:h-10"
                onClick={() => void act(call({ op: 'update_thread', thread: t.id, hidden: false }), 'Restored')}
              >
                <Undo2 size={14} />
                Restore
              </Btn>
              <InlineConfirm
                label="Delete forever"
                kind="danger-ghost"
                confirmLabel="Delete forever"
                danger
                class="max-md:h-10"
                detail="Deletes this thread forever. It cannot be restored from the trash."
                onConfirm={() => act(call({ op: 'delete_thread', thread: t.id }), 'Deleted')}
              />
            </Row>
          )}
        </For>
      </Card>
      <div class="flex flex-wrap items-center gap-x-3">
        <FlashNote show={flash.on()} text={flashText()} />
        <Problem text={error()} />
      </div>
    </Section>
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
        <Row
          icon={
            <IconBox>
              <Server size={16} />
            </IconBox>
          }
          title="Hub"
          detail={
            <Show when={activeHub()} fallback="Not connected to a hub">
              {(h) => <span class="font-mono text-[12px]">{h().url}</span>}
            </Show>
          }
        >
          <Btn small class="max-md:h-10" onClick={() => openHubSetup()}>
            Change hub
          </Btn>
        </Row>
        <Row
          icon={
            <IconBox>
              <Laptop size={16} />
            </IconBox>
          }
          title="Local runner"
          detail={
            <div class="flex min-w-0 flex-col gap-0.5">
              <Dot {...runnerStatus(row())} />
              <For each={runnerProblems()}>{(p) => <span class="break-words text-bad">{p}</span>}</For>
            </div>
          }
        >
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
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
