import { Show, createEffect, createResource, createSignal, on, onCleanup, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Check from 'lucide-solid/icons/check'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import History from 'lucide-solid/icons/rotate-ccw-clock'
import MonitorSmartphone from 'lucide-solid/icons/monitor-smartphone'
import Server from 'lucide-solid/icons/server'
import TriangleAlert from 'lucide-solid/icons/triangle-exclamation-point'
import { useAction } from '../../lib/action'
import { desktop } from '../../lib/bridge'
import { desktopUpdate, desktopUpdateReady } from '../../lib/desktop'
import { failedUpdate, isNewer, runningLine, updateSummary, versionName, when } from '../../lib/hubversion'
import { hubConnected } from '../../lib/state'
import type { Tone } from '../../lib/status'
import { call } from '../../lib/transport'
import { checkForUpdates } from '../../lib/updates'
import type { HubFailure } from '../../proto/HubFailure'
import type { HubVersion } from '../../proto/HubVersion'
import { Btn } from '../controls'
import { SwitchConfirm, going } from '../HubSwitch'
import { Card, IconBox, Problem, Row, Section } from '../kit'
import { Dot } from '../status'

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1).replace(/([^.])$/, '$1.')

function VersionTitle(props: { of: string; version: string }) {
  const name = () => versionName(props.version)
  return (
    <span class="flex min-w-0 flex-wrap items-baseline gap-x-2" title={props.version}>
      {props.of}
      <span class="flex min-w-0 items-baseline gap-1.5 text-[13px] font-normal text-mute">
        <span class="truncate" classList={{ 'font-mono text-[12px]': !name().when }}>
          {name().when ?? props.version}
        </span>
        <Show when={name().id}>
          <span class="shrink-0 font-mono text-[11.5px] text-faint">{name().id}</span>
        </Show>
      </span>
    </span>
  )
}

function WhatsNew(props: { href?: string | null }) {
  return (
    <Show when={props.href}>
      {(href) => (
        <a class="inline-flex items-center gap-0.5 text-ink underline underline-offset-2" href={href()} target="_blank" rel="noreferrer">
          What's new
          <ArrowUpRight size={12} />
        </a>
      )}
    </Show>
  )
}

const named = (version: string) => versionName(version).when ?? version

type Switching = { to: string; back: boolean }

export function Updates() {
  const app = desktop()
  const [info, { mutate, refetch }] = createResource(
    () => hubConnected(),
    (up) => (up ? call({ op: 'hub_version', check: false }) : Promise.resolve(null)),
  )
  const hub = () => (hubConnected() ? (info.latest ?? null) : null)
  const every = window.setInterval(() => !going() && hubConnected() && void refetch(), 30_000)
  onCleanup(() => clearInterval(every))

  const [failed, setFailed] = createSignal('')
  const [checkedAt, setCheckedAt] = createSignal<number | null>(null)
  const [asked, setAsked] = createSignal<Switching | null>(null)
  const checking = useAction(setFailed)
  const installing = useAction(setFailed)
  createEffect(
    on(
      hubConnected,
      (up) => {
        setAsked(null)
        if (!up) mutate(null)
      },
      { defer: true },
    ),
  )

  const loading = () => hubConnected() && !hub()
  const managed = () => !!hub()?.managed
  const retry = () => failedUpdate(hub())
  const hubUpdate = () => (managed() && !retry() ? (hub()?.update ?? null) : null)
  const appUpdate = () => desktopUpdateReady(desktopUpdate())
  const appBusy = () => installing.busy() || (appUpdate() && desktopUpdate()?.status !== 'available')

  const checkNow = () =>
    checking.run(async () => {
      const got = await checkForUpdates(managed())
      if (got.hub) mutate(got.hub)
      if (got.error) throw new Error(`Couldn't check for updates: ${got.error}`)
      setCheckedAt(Date.now())
    })

  const install = () =>
    installing.run(async () => {
      const next = await app!.updates.install()
      if (next.status === 'error' && next.error) throw new Error(next.error)
    })

  const summary = () =>
    going() || appBusy() ? 'Updating…' : updateSummary(hub(), app ? desktopUpdate() : null, checking.busy() || loading())
  const checkedText = () => {
    const at = checkedAt() ?? (managed() ? hub()?.checked_at : null)
    return at ? `Checked ${when(at)}` : undefined
  }

  return (
    <Section
      title="Updates"
      note={managed() ? "From Corra's releases on GitHub. A hub version that doesn't start is rolled back automatically." : undefined}
    >
      <Card>
        <Show when={managed() || loading() || app}>
          <Row
            icon={
              <IconBox tone={hubUpdate() || appUpdate() ? 'accent' : undefined}>
                <Show when={hubUpdate() || appUpdate()} fallback={<Check size={16} />}>
                  <CircleArrowUp size={16} />
                </Show>
              </IconBox>
            }
            title={<span role="status">{summary()}</span>}
            detail={checkedText()}
          >
            <Show when={!going() && !appBusy()}>
              <Btn small kind="ghost" class="max-md:h-10" disabled={checking.busy()} onClick={() => void checkNow()}>
                {checking.busy() ? 'Checking…' : 'Check now'}
              </Btn>
            </Show>
          </Row>
        </Show>
        <Show when={loading()}>
          <Row
            icon={
              <IconBox>
                <Server size={16} />
              </IconBox>
            }
            title="Hub"
            detail={<Dot tone="off" text="Loading…" />}
          />
        </Show>
        <Show when={hub()}>
          {(i) => (
            <Row
              icon={
                <IconBox>
                  <Server size={16} />
                </IconBox>
              }
              title={<VersionTitle of="Hub" version={i().version} />}
              detail={<HubLine info={i()} update={hubUpdate()} />}
            >
              <Show when={!going() && hubUpdate()}>
                {(to) => (
                  <Btn small kind="primary" class="max-md:h-10" onClick={() => setAsked({ to: to(), back: false })}>
                    Update hub
                  </Btn>
                )}
              </Show>
            </Row>
          )}
        </Show>
        <Show when={app}>
          <Row
            icon={
              <IconBox>
                <MonitorSmartphone size={16} />
              </IconBox>
            }
            title={<VersionTitle of="App" version={desktopUpdate()?.currentVersion ?? '…'} />}
            detail={<AppLine />}
          >
            <Show when={desktopUpdate()?.status === 'available'}>
              <Btn small kind="primary" class="max-md:h-10" disabled={installing.busy()} onClick={() => void install()}>
                Update app
              </Btn>
            </Show>
          </Row>
        </Show>
        <Show when={hub()}>{(i) => <Previous info={i()} onSwitch={setAsked} />}</Show>
        <Show when={hub()?.failed}>
          {(f) => (
            <Failed
              failure={f()}
              running={hub()?.version}
              onRetry={retry() && !going() ? () => setAsked({ to: f().version, back: false }) : undefined}
            />
          )}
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
      <Problem text={failed() || hub()?.launcher_error || ''} />
    </Section>
  )
}

function HubLine(props: { info: HubVersion; update: string | null }) {
  const line = (): { tone: Tone; text: JSX.Element } => {
    const i = props.info
    const g = going()
    if (g) return { tone: 'accent', text: `${g.restarting ? 'Restarting into' : 'Getting'} ${named(g.to)}…` }
    if (props.update)
      return {
        tone: 'accent',
        text: (
          <>
            {named(props.update)} is available{i.changes ? ' · ' : ''}
            <WhatsNew href={i.changes} />
          </>
        ),
      }
    const running = runningLine(i)
    return { tone: running.bad ? 'bad' : 'ok', text: running.text }
  }
  return <Dot tone={line().tone} text={line().text} />
}

function AppLine() {
  const line = (): { tone: Tone; text: JSX.Element } => {
    const u = desktopUpdate()
    switch (u?.status) {
      case 'checking':
        return { tone: 'off', text: 'Checking for updates…' }
      case 'available':
        return {
          tone: 'accent',
          text: (
            <>
              {named(u.availableVersion ?? 'A new version')} is available{u.changesUrl ? ' · ' : ''}
              <WhatsNew href={u.changesUrl} />
            </>
          ),
        }
      case 'downloading':
        return { tone: 'accent', text: `Downloading the update… ${u.progressPct ?? 0}%` }
      case 'verifying':
        return { tone: 'accent', text: 'Checking the release signature…' }
      case 'restarting':
        return { tone: 'accent', text: 'Restarting Corra…' }
      case 'error':
        return { tone: 'bad', text: u.error || "Couldn't check for updates" }
      default:
        return { tone: 'ok', text: 'Running on this computer' }
    }
  }
  return <Dot tone={line().tone} text={line().text} />
}

function Previous(props: { info: HubVersion; onSwitch: (to: Switching) => void }) {
  const previous = () => {
    const i = props.info
    if (!i.managed || !i.previous || i.previous === i.update) return null
    return { version: i.previous, older: isNewer(i.version, i.previous), tooOld: i.previous_too_old }
  }
  return (
    <Show when={previous()}>
      {(p) => (
        <Row
          icon={
            <IconBox>
              <History size={16} />
            </IconBox>
          }
          title={<VersionTitle of="Previous hub" version={p().version} />}
          detail={p().tooOld ? "Can't go back past a database change" : 'Kept on the hub to go back to'}
        >
          <Show when={!going() && !p().tooOld}>
            <Btn small class="max-md:h-10" onClick={() => props.onSwitch({ to: p().version, back: p().older })}>
              {p().older ? 'Roll back' : 'Switch back'}
            </Btn>
          </Show>
        </Row>
      )}
    </Show>
  )
}

function Failed(props: { failure: HubFailure; running?: string; onRetry?: () => void }) {
  const [log, setLog] = createSignal(false)
  return (
    <div>
      <Row
        icon={
          <IconBox tone="warn">
            <TriangleAlert size={16} />
          </IconBox>
        }
        title={<VersionTitle of="Failed hub update" version={props.failure.version} />}
        detail={
          <>
            <span class="text-ink">
              {props.failure.version === props.running
                ? 'Failed its first start, then started again'
                : 'Didn’t start, so the hub went back'}
            </span>{' '}
            · {when(props.failure.at)}
          </>
        }
      >
        <Show when={props.onRetry}>
          {(retry) => (
            <Btn small class="max-md:h-10" onClick={() => retry()()}>
              Try again
            </Btn>
          )}
        </Show>
      </Row>
      <div class="-mt-1.5 px-4 pb-3 text-[12.5px] text-mute sm:pl-[60px]">
        {sentence(props.failure.reason)}
        <Show when={props.failure.log.length}>
          <button data-ui="button" class="mt-1.5 flex items-center gap-1 hover:text-ink" onClick={() => setLog(!log())}>
            <ChevronDown size={14} class={log() ? 'rotate-180' : ''} />
            {log() ? 'Hide its last log lines' : 'Show its last log lines'}
          </button>
          <Show when={log()}>
            <pre class="mt-2 max-h-64 overflow-auto rounded-lg bg-ink/[0.04] p-2.5 font-mono text-[11.5px] leading-[1.5] break-words whitespace-pre-wrap">
              {props.failure.log.join('\n')}
            </pre>
          </Show>
        </Show>
      </div>
    </div>
  )
}
