import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import MonitorSmartphone from '~glyph/devices'
import Server from '~glyph/hard-drives'
import TriangleAlert from '~glyph/warning'
import { useAction } from '../../lib/action'
import { desktop } from '../../lib/bridge'
import { desktopUpdate, desktopUpdateReady, followsHub } from '../../lib/desktop'
import { bytes } from '../../lib/format'
import { appStanding, failedUpdate, hubStanding, isNewer, named, versionName, when } from '../../lib/hubversion'
import { hubConnected, state } from '../../lib/state'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { changes, checkForUpdates } from '../../lib/updates'
import { machineTitle } from '../../lib/machines'
import { keepsAgents, latestAgents, type AgentChange } from '../../lib/agentupdates'
import { UpdateAgentButton, changeText, updatingAgent } from '../AgentUpdates'
import { AgentIcon } from '../icons'
import type { AgentKind } from '../../proto/AgentKind'
import type { Tone } from '../../lib/status'
import type { HubFailure } from '../../proto/HubFailure'
import type { HubVersion } from '../../proto/HubVersion'
import { Btn } from '../controls'
import { SwitchConfirm, going } from '../HubSwitch'
import { LogBox } from '../LogBox'
import { Card, Fold, Line, Problem, Row, Section } from '../kit'
import { Dot } from '../status'
import { ExtLink } from '../SignInCode'
import { panelText } from './shared'

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1).replace(/([^.])$/, '$1.')

const LARGE_DB = 1024 ** 3

type Switching = { to: string; back: boolean }

export function Updates() {
  const app = desktop()
  const info = createKept(
    'hub-version',
    () => ({}),
    () => call({ op: 'hub_version', check: false }),
    { when: hubConnected },
  )
  const hub = () => info.value() ?? null
  const every = window.setInterval(() => !going() && hubConnected() && void info.ask(), 30_000)
  onCleanup(() => clearInterval(every))

  const [failed, setFailed] = createSignal('')
  const [asked, setAsked] = createSignal<Switching | null>(null)
  const checking = useAction(setFailed)
  const installing = useAction(setFailed)
  createEffect(on(hubConnected, () => setAsked(null), { defer: true }))

  const managed = () => !!hub()?.managed
  const retry = () => failedUpdate(hub())
  const hubUpdate = () => (hubConnected() && managed() && !retry() ? (hub()?.update ?? null) : null)
  const appStartable = () => desktopUpdateReady(desktopUpdate()) && ['available', 'failed'].includes(desktopUpdate()!.status)
  const appBusy = () => installing.busy() || (desktopUpdateReady(desktopUpdate()) && !appStartable())

  const checkNow = () =>
    checking.run(async () => {
      const got = await checkForUpdates(managed())
      if (got.hub) info.set(got.hub)
      if (got.error) throw new Error(`Couldn't check for updates: ${got.error}`)
    })

  const install = () =>
    installing.run(async () => {
      const next = await app!.updates.install()
      if (next.error) throw new Error(`Couldn't update the app. ${next.error}`)
    })

  const check = () => (
    <Show when={hubConnected() && !going() && !appBusy()}>
      <Btn small kind="ghost" class="max-md:h-10" disabled={checking.busy()} onClick={() => void checkNow()}>
        Check now
      </Btn>
    </Show>
  )

  return (
    <Section title="Versions">
      <Card>
        <Show when={hub() || hubConnected()}>
          <Show when={hub()} fallback={<Line icon={<Server size={16} />} name="Hub" detail={<Dot tone="off" text="Loading…" />} />}>
            {(i) => <Hub info={i()} checking={checking.busy()} update={hubUpdate()} check={check()} onSwitch={setAsked} />}
          </Show>
          <Show when={hub()?.failed}>
            {(f) => (
              <Failed
                failure={f()}
                running={hub()?.version}
                onRetry={hubConnected() && retry() && !going() ? () => setAsked({ to: f().version, back: false }) : undefined}
              />
            )}
          </Show>
        </Show>
        <Show when={app}>
          <Line
            icon={<MonitorSmartphone size={16} />}
            name={`App ${named(desktopUpdate()?.currentVersion ?? '')}`.trim()}
            detail={
              <Dot
                {...(followsHub(desktopUpdate()) ? { tone: 'ok' as const, text: 'Updates with the hub' } : appStanding(desktopUpdate()))}
              />
            }
          >
            <Show when={appStartable()} fallback={hub() && !hubUpdate() ? undefined : check()}>
              <span class="text-[12.5px]">
                <Show when={desktopUpdate()?.changesUrl}>{(url) => <ExtLink href={url()} label="What's new" />}</Show>
              </span>
              <Btn small kind="primary" class="ml-1 max-md:h-10" disabled={installing.busy()} onClick={() => void install()}>
                {desktopUpdate()?.status === 'failed' ? 'Try again' : 'Update app'}
              </Btn>
            </Show>
          </Line>
        </Show>
        <Show when={hub() || hubConnected()}>
          <For each={agentKinds()}>{(h) => <AgentLine kind={h.kind} name={h.name} onError={setFailed} />}</For>
        </Show>
      </Card>
      <Show when={asked()}>
        {(s) => (
          <SwitchConfirm
            class="mt-3"
            to={s().to}
            back={s().back}
            onCancel={() => setAsked(null)}
            onStarted={() => (setAsked(null), setFailed(''))}
            onError={setFailed}
          />
        )}
      </Show>
      <Problem text={failed() || hub()?.launcher_error || hub()?.check_error || ''} />
    </Section>
  )
}

const withAgent = (kind: AgentKind) =>
  Object.values(state.machines).filter((m) => keepsAgents(m) && m.info?.agents.some((a) => a.kind === kind && a.version))

const agentKinds = () => state.harnesses.filter((h) => withAgent(h.kind).length)

function agentStanding(behind: AgentChange[]): { tone: Tone; text: string } {
  const on = (n: number) => (n === 1 ? '1 machine' : `${n} machines`)
  const count = (state: AgentChange['state']) => behind.filter((c) => c.state === state && !updatingAgent(c)).length
  const updating = behind.filter(updatingAgent).length
  if (count('failed')) return { tone: 'bad', text: `Didn’t update on ${on(count('failed'))}` }
  if (updating) return { tone: 'accent', text: `Updating on ${on(updating)}…` }
  if (count('waiting')) return { tone: 'accent', text: `Waiting to update on ${on(count('waiting'))}` }
  if (count('ready')) return { tone: 'accent', text: `Behind on ${on(count('ready'))}` }
  const offline = behind.filter((c) => c.state === 'away' && !c.alone).length
  if (offline) return { tone: 'off', text: `Behind on ${offline === 1 ? '1 offline computer' : `${offline} offline computers`}` }
  const asleep = behind.filter((c) => c.state === 'away' && c.alone).length
  if (asleep) return { tone: 'off', text: `${on(asleep)} ${asleep === 1 ? 'gets it when it wakes' : 'get it when they wake'}` }
  return { tone: 'ok', text: 'Up to date' }
}

function AgentLine(props: { kind: AgentKind; name: string; onError: (message: string) => void }) {
  const [open, setOpen] = createSignal(false)
  const behind = () => changes().filter((c) => c.agent === props.kind)
  const machines = createMemo(() => {
    const late = new Set(behind().map((c) => c.machine))
    return withAgent(props.kind).sort(
      (a, b) => Number(late.has(b.id)) - Number(late.has(a.id)) || machineTitle(a).localeCompare(machineTitle(b)),
    )
  })
  const latest = () => latestAgents(Object.values(state.machines))[props.kind]
  return (
    <Fold
      icon={<AgentIcon agent={props.kind} size={16} />}
      name={`${props.name} ${latest() ?? ''}`.trim()}
      detail={latest() ? <Dot {...agentStanding(behind())} /> : <Dot tone="off" text="Not checked yet" />}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <For each={machines()}>
        {(m) => {
          const change = () => behind().find((c) => c.machine === m.id)
          return (
            <Row
              indent
              title={machineTitle(m)}
              detail={change() ? changeText(change()!) : m.info?.agents.find((a) => a.kind === props.kind)?.version}
            >
              <Show when={change()}>{(c) => <UpdateAgentButton change={c()} onError={props.onError} />}</Show>
            </Row>
          )
        }}
      </For>
    </Fold>
  )
}

function Hub(props: {
  info: HubVersion
  checking: boolean
  update: string | null
  check?: JSX.Element
  onSwitch: (to: Switching) => void
}) {
  const [open, setOpen] = createSignal(false)
  const stats = createKept(
    'db-stats',
    () => open() && {},
    () => call({ op: 'db_stats' }),
  )
  const i = () => props.info
  const line = () => {
    const g = going()
    if (g) return { tone: 'accent' as const, text: `${g.restarting ? 'Restarting into' : 'Getting'} ${named(g.to)}…` }
    return hubStanding(i(), props.checking)
  }
  const checked = () => (i().managed && i().checked_at ? `Checked ${when(i().checked_at!)}. ` : '')
  const previous = () => {
    const p = i().previous
    return i().managed && p && p !== i().update ? { version: p, older: isNewer(i().version, p), tooOld: i().previous_too_old } : null
  }
  return (
    <Fold
      icon={<Server size={16} />}
      name={`Hub ${named(i().version)}`}
      detail={<Dot tone={line().tone} text={line().text} />}
      action={
        <Show when={!going() && props.update} fallback={props.check}>
          {(to) => (
            <>
              <span class="text-[12.5px] max-sm:hidden">
                <Show when={i().changes}>{(url) => <ExtLink href={url()} label="What's new" />}</Show>
              </span>
              <Btn small kind="primary" class="ml-1 max-md:h-10" onClick={() => props.onSwitch({ to: to(), back: false })}>
                Update hub
              </Btn>
            </>
          )}
        </Show>
      }
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <p class={panelText}>
        {i().managed
          ? `${checked()}Updates come from Corra's releases on GitHub. A version that doesn't start is rolled back automatically.`
          : "This hub isn't run by Corra's launcher, so it's updated by deploying it again."}
        <Show when={versionName(i().version).id}>{(id) => <> Built from {id()}.</>}</Show>
        <Show when={i().changes}>
          {(url) => (
            <span class="sm:hidden">
              {' '}
              <ExtLink href={url()} label="What's new" />
            </span>
          )}
        </Show>
        <Show when={props.update}>
          <span class="-ml-2.5 block pt-1.5">{props.check}</span>
        </Show>
      </p>
      <Show when={previous()}>
        {(p) => (
          <Row
            indent
            title={`Previous hub ${named(p().version)}`}
            detail={p().tooOld ? "Can't go back past a database change." : 'Kept on the hub to go back to.'}
          >
            <Show when={!going() && !p().tooOld}>
              <Btn small class="max-md:h-10" onClick={() => props.onSwitch({ to: p().version, back: p().older })}>
                {p().older ? 'Roll back' : 'Switch back'}
              </Btn>
            </Show>
          </Row>
        )}
      </Show>
      <Show when={(stats.value()?.db_bytes ?? 0) >= LARGE_DB && stats.value()?.db_bytes}>
        {(size) => (
          <Row indent title="Database">
            <span class="text-[12.5px] text-mute tabular-nums">{bytes(size())}</span>
          </Row>
        )}
      </Show>
    </Fold>
  )
}

function Failed(props: { failure: HubFailure; running?: string; onRetry?: () => void }) {
  const [log, setLog] = createSignal(false)
  return (
    <div class="sm:[--indent:3rem]">
      <Row
        icon={
          <span class="flex w-5 shrink-0 justify-center text-warn">
            <TriangleAlert size={16} />
          </span>
        }
        title={`Failed hub update ${named(props.failure.version)}`}
        detail={`${props.failure.version === props.running ? 'Failed its first start, then started again' : 'Didn’t start, so the hub went back'}, ${when(props.failure.at)}.`}
      >
        <Show when={props.onRetry}>
          {(retry) => (
            <Btn small class="max-md:h-10" onClick={() => retry()()}>
              Try again
            </Btn>
          )}
        </Show>
      </Row>
      <div class="-mt-1.5 px-4 pb-3 text-[12.5px] text-mute sm:pl-[var(--indent,1rem)]">
        {sentence(props.failure.reason)}
        <Show when={props.failure.log.length}>
          <button data-ui="button" class="mt-1.5 flex items-center gap-1 hover:text-ink" onClick={() => setLog(!log())}>
            <ChevronDown size={14} class={log() ? 'rotate-180' : ''} />
            {log() ? 'Hide its last log lines' : 'Show its last log lines'}
          </button>
          <Show when={log()}>
            <LogBox class="mt-2" text={props.failure.log.join('\n')} />
          </Show>
        </Show>
      </div>
    </div>
  )
}
