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
import { call, state, updateSettings } from '../../lib/store'
import { hubOrigin, newPairingCode, signOut } from '../../lib/auth'
import { agoText } from '../../lib/format'
import { runningLine, versionName, when } from '../../lib/hubversion'
import type { HubVersion } from '../../proto/HubVersion'
import { Btn } from '../bits'
import { SwitchConfirm, going } from '../HubSwitch'
import { AddRow, Card, DaysField, Dot, IconBox, InlineConfirm, Page, Problem, Row, Section } from './shared'

export function HubPage() {
  return (
    <Page title="Hub" subtitle="Its version, the devices signed in to it and what it stores.">
      <Version />
      <Devices />
      <Data />
      <Trash />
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
          <span class="shrink-0 font-mono text-[11.5px] font-normal text-faint">{versionName(props.version).id}</span>
        </span>
      )}
    </Show>
  )
}

function Version() {
  const [info, { mutate, refetch }] = createResource(() => call<HubVersion>({ op: 'hub_version', check: false }))
  const [checking, setChecking] = createSignal(false)
  const [pendingSwitch, setPendingSwitch] = createSignal<{ to: string; back: boolean } | null>(null)
  createEffect(
    on(
      () => state.conn,
      (c) => {
        if (c === 'open') void refetch()
      },
      { defer: true },
    ),
  )
  const every = window.setInterval(() => !going() && void refetch(), 30_000)
  onCleanup(() => clearInterval(every))
  const [error, setError] = createSignal('')
  const [log, setLog] = createSignal(false)
  const checkNow = async () => {
    setChecking(true)
    setError('')
    try {
      mutate(await call<HubVersion>({ op: 'hub_version', check: true }))
    } catch (e) {
      setError((e as Error).message)
    }
    setChecking(false)
  }
  const managed = () => !!info()?.managed
  const update = () => (managed() ? (info()?.update ?? null) : null)
  const retry = () => !!update() && info()?.failed?.version === update()
  const previous = () => {
    const i = info()
    if (!i?.managed || !i.previous || i.previous === i.update) return null
    return { version: i.previous, older: i.previous < i.version, tooOld: i.previous_too_old }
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
    <Section title="Version" note="From corra's releases on GitHub. A version that doesn't start is rolled back automatically.">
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
            <Btn small kind="ghost" disabled={checking()} onClick={() => void checkNow()}>
              {checking() ? 'Checking…' : 'Check now'}
            </Btn>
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
              <Btn small kind="primary" onClick={() => setPendingSwitch({ to: update()!, back: false })}>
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
                <Btn small onClick={() => setPendingSwitch({ to: p().version, back: p().older })}>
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
                  <Btn small onClick={() => setPendingSwitch({ to: f().version, back: false })}>
                    Try again
                  </Btn>
                </Show>
              </Row>
              <div class="-mt-1.5 px-4 pb-3 text-[12.5px] text-mute sm:pl-[60px]">
                {sentence(f().reason)}
                <Show when={f().log.length}>
                  <button class="mt-1.5 flex items-center gap-1 hover:text-ink" onClick={() => setLog(!log())}>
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

type SessionRow = {
  id: string
  current: boolean
  method: 'key' | 'pair' | 'cli'
  title: string
  form?: 'phone' | 'tablet' | 'desktop' | null
  created: number
  used?: number | null
  expires: number
  push?: boolean
}

const METHODS: Record<SessionRow['method'], string> = {
  key: 'Signed in with the key',
  pair: 'Paired with a code',
  cli: 'Added on the hub',
}

function DeviceIcon(props: { form?: SessionRow['form'] }) {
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

function sessionDetail(s: SessionRow): string {
  const parts = [METHODS[s.method] ?? 'Signed in', agoText(s.created)]
  if (s.used && !s.current) parts.push(`last used ${agoText(s.used)}`)
  if (s.push) parts.push('notifications on')
  return parts.join(' · ')
}

function Devices() {
  const [code, setCode] = createSignal('')
  const [error, setError] = createSignal('')
  const [sessions, { refetch }] = createResource(
    () => state.conn === 'open',
    (up) => (up ? call<SessionRow[]>({ op: 'sessions' }) : Promise.resolve([] as SessionRow[])),
  )
  const addDevice = async () => {
    setError('')
    try {
      setCode(await newPairingCode())
    } catch (e) {
      setError((e as Error).message)
    }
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
                onConfirm={() =>
                  (s.current ? signOutHere() : call({ op: 'revoke_session', session: s.id }).then(() => refetch())).catch((e) =>
                    setError((e as Error).message),
                  )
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
                Scan this with the phone's camera, or open corra on it, choose Use a pairing code and type the code. It works once, within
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
      <Problem text={error()} />
    </Section>
  )
}

function Data() {
  const [status] = createResource(() => call<{ db_bytes: number | null }>({ op: 'db_stats' }))
  const [error, setError] = createSignal('')
  const size = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(2)} GB` : `${(n / 1e6).toFixed(1)} MB`)
  return (
    <Section title="Data">
      <Card>
        <Row title="Database">
          <span class="text-mute tabular-nums">{status()?.db_bytes != null ? size(status()!.db_bytes!) : '…'}</span>
        </Row>
        <Row title="Empty the trash" detail="Leave blank to keep trashed threads.">
          <span class="text-mute">after</span>
          <DaysField
            label="Empty the trash after days"
            saved={String(state.settings.retention_days ?? '30')}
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
  const run = (p: Promise<unknown>) => p.catch((e) => setError((e as Error).message))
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
              <Btn small class="max-md:h-10" onClick={() => void run(call({ op: 'update_thread', thread: t.id, hidden: false }))}>
                <Undo2 size={14} />
                Restore
              </Btn>
              <InlineConfirm
                label="Delete forever"
                kind="danger-ghost"
                confirmLabel="Delete forever"
                danger
                class="max-md:h-10"
                onConfirm={() => run(call({ op: 'delete_thread', thread: t.id }))}
              />
            </Row>
          )}
        </For>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
