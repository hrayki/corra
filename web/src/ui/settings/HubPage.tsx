import { For, Match, Show, Switch, createEffect, createMemo, createResource, createSignal, on, onCleanup, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Smartphone from 'lucide-solid/icons/smartphone'
import Tablet from 'lucide-solid/icons/tablet'
import Laptop from 'lucide-solid/icons/laptop'
import MonitorSmartphone from 'lucide-solid/icons/monitor-smartphone'
import Server from 'lucide-solid/icons/server'
import History from 'lucide-solid/icons/rotate-ccw-clock'
import TriangleAlert from 'lucide-solid/icons/triangle-exclamation-point'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import Undo2 from 'lucide-solid/icons/undo-2'
import { renderSVG } from 'uqr'
import { call } from '../../lib/transport'
import { hubConnected, localConnected, state, thisComputer } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import { hubOrigin, newPairingCode, signOut } from '../../lib/auth'
import { openHubSetup } from '../../lib/connect'
import { autoPairError, pairThisComputer, pairing as autoPairing } from '../../lib/pair'
import { agoText, bytes } from '../../lib/format'
import { isNewer, runningLine, versionName, when } from '../../lib/hubversion'
import { desktop } from '../../lib/bridge'
import { desktopUpdate, desktopUpdateReady } from '../../lib/desktop'
import type { DeviceForm } from '../../proto/DeviceForm'
import type { SignInMethod } from '../../proto/SignInMethod'
import type { SignedIn } from '../../proto/SignedIn'
import type { Tone } from '../../lib/status'
import { Btn } from '../controls'
import { SwitchConfirm, going } from '../HubSwitch'
import { AddRow, InlineConfirm } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { DaysField, FlashNote, useFlash } from './shared'
import { Dot } from '../status'
import { errorText, useAction, type Action } from '../../lib/action'

export function HubPage() {
  const hubUp = () => hubConnected()
  return (
    <Page title="Hub">
      <Show when={hubUp()}>
        <Version />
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

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1).replace(/([^.])$/, '$1.')

function VersionTitle(props: { version: string }) {
  return (
    <Show when={versionName(props.version).when} fallback={<span class="truncate font-mono text-[12.5px]">{props.version}</span>}>
      {(w) => (
        <span class="flex min-w-0 items-baseline gap-2" title={props.version}>
          <span class="truncate">{w()}</span>
          <Show when={versionName(props.version).id}>
            <span class="shrink-0 font-mono text-[11.5px] font-normal text-faint">{versionName(props.version).id}</span>
          </Show>
        </span>
      )}
    </Show>
  )
}

function Version() {
  const [info, { mutate, refetch }] = createResource(() => call({ op: 'hub_version', check: false }))
  const [checking, setChecking] = createSignal(false)
  const [pendingSwitch, setPendingSwitch] = createSignal<{ to: string; back: boolean } | null>(null)
  createEffect(
    on(
      () => hubConnected(),
      (up) => {
        if (up) void refetch()
      },
      { defer: true },
    ),
  )
  const every = window.setInterval(() => !going() && void refetch(), 30_000)
  onCleanup(() => clearInterval(every))
  const [error, setError] = createSignal('')
  const [log, setLog] = createSignal(false)
  const checked = useFlash()
  const checkNow = async () => {
    setChecking(true)
    setError('')
    try {
      mutate(await call({ op: 'hub_version', check: true }))
      checked.flash()
    } catch (e) {
      setError(errorText(e))
    }
    setChecking(false)
  }
  const managed = () => !!info()?.managed
  const update = () => (managed() ? (info()?.update ?? null) : null)
  const retry = () => !!update() && info()?.failed?.version === update()
  const previous = () => {
    const i = info()
    if (!i?.managed || !i.previous || i.previous === i.update) return null
    return { version: i.previous, older: isNewer(i.version, i.previous), tooOld: i.previous_too_old }
  }
  const running = (): JSX.Element => {
    const g = going()
    if (g)
      return (
        <Dot
          tone="accent"
          text={
            <span class="text-ink">
              {g.restarting ? 'Restarting into ' : 'Getting '}
              <span class="font-mono">{g.to}</span>…
            </span>
          }
        />
      )
    const i = info()
    if (!i) return <Dot tone="off" text="Checking…" />
    const line = runningLine(i)
    return <Dot tone={line.bad ? 'bad' : 'ok'} text={line.text} />
  }
  return (
    <Section
      title="Hub version"
      note={managed() ? "From Corra's releases on GitHub. A version that doesn't start is rolled back automatically." : undefined}
    >
      <Card>
        <Row
          icon={
            <IconBox>
              <Server size={16} />
            </IconBox>
          }
          title={<VersionTitle version={info()?.version ?? '…'} />}
          detail={running()}
        >
          <Show when={managed() && !info()?.update && !info()?.trial && !going()}>
            <Btn small kind="ghost" class="max-md:h-10" disabled={checking()} onClick={() => void checkNow()}>
              {checking() ? 'Checking…' : 'Check now'}
            </Btn>
            <FlashNote show={checked.on() && !checking()} text="Checked" />
          </Show>
        </Row>
        <Show when={update() && !retry()}>
          <Row
            icon={
              <IconBox tone="accent">
                <CircleArrowUp size={16} />
              </IconBox>
            }
            title={<VersionTitle version={update()!} />}
            detail={
              <>
                New version
                <Show when={info()?.changes}>
                  {(c) => (
                    <>
                      {' · '}
                      <a
                        class="inline-flex items-center gap-0.5 text-ink underline underline-offset-2"
                        href={c()}
                        target="_blank"
                        rel="noreferrer"
                      >
                        What's new
                        <ArrowUpRight size={12} />
                      </a>
                    </>
                  )}
                </Show>
              </>
            }
          >
            <Show when={!going()}>
              <Btn small kind="primary" class="max-md:h-10" onClick={() => setPendingSwitch({ to: update()!, back: false })}>
                Update
              </Btn>
            </Show>
          </Row>
        </Show>
        <Show when={previous()}>
          {(p) => (
            <Row
              icon={
                <IconBox>
                  <History size={16} />
                </IconBox>
              }
              title={<VersionTitle version={p().version} />}
              detail={p().tooOld ? "Previous version · can't go back past a database change" : 'Previous version'}
            >
              <Show when={!going() && !p().tooOld}>
                <Btn small class="max-md:h-10" onClick={() => setPendingSwitch({ to: p().version, back: p().older })}>
                  {p().older ? 'Roll back' : 'Switch back'}
                </Btn>
              </Show>
            </Row>
          )}
        </Show>
        <Show when={info()?.failed}>
          {(f) => (
            <div>
              <Row
                icon={
                  <IconBox tone="warn">
                    <TriangleAlert size={16} />
                  </IconBox>
                }
                title={<VersionTitle version={f().version} />}
                detail={
                  <>
                    <span class="text-ink">
                      {f().version === info()?.version
                        ? 'Failed its first start, then started again'
                        : 'Didn’t start, so the hub went back'}
                    </span>{' '}
                    · {when(f().at)}
                  </>
                }
              >
                <Show when={retry() && !going()}>
                  <Btn small class="max-md:h-10" onClick={() => setPendingSwitch({ to: f().version, back: false })}>
                    Try again
                  </Btn>
                </Show>
              </Row>
              <div class="-mt-1.5 px-4 pb-3 text-[12.5px] text-mute sm:pl-[60px]">
                {sentence(f().reason)}
                <Show when={f().log.length}>
                  <button data-ui="button" class="mt-1.5 flex items-center gap-1 hover:text-ink" onClick={() => setLog(!log())}>
                    <ChevronDown size={14} class={log() ? 'rotate-180' : ''} />
                    {log() ? 'Hide its last log lines' : 'Show its last log lines'}
                  </button>
                  <Show when={log()}>
                    <pre class="mt-2 max-h-64 overflow-auto rounded-lg bg-ink/[0.04] p-2.5 font-mono text-[11.5px] leading-[1.5] break-words whitespace-pre-wrap">
                      {f().log.join('\n')}
                    </pre>
                  </Show>
                </Show>
              </div>
            </div>
          )}
        </Show>
      </Card>
      <Show when={pendingSwitch()}>
        {(s) => (
          <SwitchConfirm
            class="mt-3"
            to={s().to}
            back={s().back}
            onCancel={() => setPendingSwitch(null)}
            onStarted={() => (setPendingSwitch(null), setError(''))}
            onError={setError}
          />
        )}
      </Show>
      <Problem text={error() || info()?.launcher_error || ''} />
    </Section>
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
  const [info] = createResource(() => d.info().catch(() => null))
  const [runner, { refetch: refetchRunner }] = createResource(() => d.runner.status().catch(() => null))
  const [error, setError] = createSignal('')
  const runnerAct = useAction(setError)
  const pairing = useAction(setError)
  const checking = useAction(setError)
  const installing = useAction(setError)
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

  const updateAction = (act: Action, f: () => Promise<{ status: string; error?: string | null }>) =>
    act.run(async () => {
      const next = await f()
      if (next.status === 'error' && next.error) throw new Error(next.error)
    })

  const updateState = () => desktopUpdate()
  const versionRaw = () => info()?.version ?? updateState()?.currentVersion ?? ''
  const versionParts = () => versionName(versionRaw())
  const updateStatus = (): { tone: Tone; text: string } => {
    const u = updateState()
    switch (u?.status) {
      case 'checking':
        return { tone: 'off', text: 'Checking for updates…' }
      case 'available':
        return { tone: 'accent', text: `Update available · ${versionName(u.availableVersion ?? '').when ?? u.availableVersion ?? ''}` }
      case 'downloading':
        return { tone: 'accent', text: `Downloading the update… ${u.progressPct ?? 0}%` }
      case 'verifying':
        return { tone: 'accent', text: 'Checking the release signature…' }
      case 'restarting':
        return { tone: 'accent', text: 'Restarting Corra…' }
      case 'up_to_date':
        return { tone: 'ok', text: 'Up to date' }
      case 'error':
        return { tone: 'bad', text: u.error || "Couldn't check for updates" }
      default:
        return { tone: 'off', text: "Hasn't checked for updates yet" }
    }
  }
  const updateBusy = () => {
    const s = updateState()?.status
    return installing.busy() || s === 'downloading' || s === 'verifying' || s === 'restarting'
  }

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
        <Row
          icon={
            <Show
              when={desktopUpdateReady(updateState())}
              fallback={
                <IconBox>
                  <MonitorSmartphone size={16} />
                </IconBox>
              }
            >
              <IconBox tone="accent">
                <CircleArrowUp size={16} />
              </IconBox>
            </Show>
          }
          title={
            <>
              App version
              <Show
                when={versionParts().when}
                fallback={<span class="font-mono text-[12px] font-normal text-mute">{versionRaw() || '…'}</span>}
              >
                {(w) => (
                  <span class="inline-flex min-w-0 items-baseline gap-1.5 font-normal" title={versionRaw()}>
                    <span class="truncate text-[13px] text-mute">{w()}</span>
                    <Show when={versionParts().id}>
                      <span class="shrink-0 font-mono text-[11.5px] text-faint">{versionParts().id}</span>
                    </Show>
                  </span>
                )}
              </Show>
            </>
          }
          detail={<Dot {...updateStatus()} />}
        >
          <Show
            when={updateState()?.status === 'available'}
            fallback={
              <Show when={!updateBusy()}>
                <Btn
                  small
                  kind="ghost"
                  class="max-md:h-10"
                  disabled={checking.busy()}
                  onClick={() => void updateAction(checking, () => d.updates.check())}
                >
                  {checking.busy() ? 'Checking…' : 'Check now'}
                </Btn>
              </Show>
            }
          >
            <Btn
              small
              kind="primary"
              class="max-md:h-10"
              disabled={installing.busy()}
              onClick={() => void updateAction(installing, () => d.updates.install())}
            >
              Update
            </Btn>
          </Show>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
