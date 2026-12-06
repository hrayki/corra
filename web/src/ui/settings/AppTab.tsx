import { For, Match, Show, Switch, createEffect, createResource, createSignal, on, onCleanup, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Smartphone from 'lucide-solid/icons/smartphone'
import Tablet from 'lucide-solid/icons/tablet'
import Laptop from 'lucide-solid/icons/laptop'
import MonitorSmartphone from 'lucide-solid/icons/monitor-smartphone'
import QrCode from 'lucide-solid/icons/qr-code'
import Bell from 'lucide-solid/icons/bell'
import Server from 'lucide-solid/icons/server'
import History from 'lucide-solid/icons/rotate-ccw-clock'
import TriangleAlert from 'lucide-solid/icons/triangle-exclamation-point'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import { renderSVG } from 'uqr'
import { call, openHubSetup, state, thisComputer, thisComputerName, updateSettings } from '../../lib/store'
import { createPairingCode } from '../../lib/machines'
import { hubOrigin, newPairingCode, signOut } from '../../lib/auth'
import { desktop, desktopUpdate, desktopUpdateReady, localConnected } from '../../lib/desktop'
import { choice, setChoice, type ThemeChoice } from '../../lib/theme'
import { agoText } from '../../lib/format'
import { runningLine, versionName, when } from '../../lib/hubversion'
import { openOnlyReason, pushState, turnOff, turnOn, type PushState } from '../../lib/notify'
import type { HubVersion } from '../../proto/HubVersion'
import { Btn, inputClass } from '../bits'
import { Card, InlineConfirm, Section } from './shared'
import { SwitchConfirm, going } from '../HubSwitch'

export function AppTab() {
  const hubUp = () => state.conn === 'open'
  return (
    <>
      <Appearance />
      <Show when={desktop()}>
        <DesktopApp />
      </Show>
      <Show when={hubUp()}>
        <Notifications />
        <AutoCompact />
        <Compaction />
        <Version />
      </Show>
      <Devices />
    </>
  )
}

type RunnerRow =
  | { kind: 'stopped'; installed: boolean }
  | { kind: 'pairing' }
  | { kind: 'running' }
  | { kind: 'paired' }
  | { kind: 'unpaired' }
  | { kind: 'elsewhere'; hub: string }

function DesktopApp() {
  const d = desktop()!
  const [activeHub] = createResource(() => d.hubs.active().catch(() => null))
  const [info] = createResource(() => d.info().catch(() => null))
  const [runner, { refetch: refetchRunner }] = createResource(() => d.runner.status().catch(() => null))
  const [runnerBusy, setRunnerBusy] = createSignal(false)
  const [checking, setChecking] = createSignal(false)
  const [installing, setInstalling] = createSignal(false)
  const [error, setError] = createSignal('')

  const startRunner = async () => {
    setRunnerBusy(true)
    setError('')
    try {
      await d.runner.startLocal()
      await refetchRunner()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setRunnerBusy(false)
    }
  }

  const restartRunner = async () => {
    setRunnerBusy(true)
    setError('')
    try {
      await d.runner.restart()
      await refetchRunner()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setRunnerBusy(false)
    }
  }

  const [pairing, setPairing] = createSignal(false)
  const row = (): RunnerRow => {
    if (pairing()) return { kind: 'pairing' }
    if (!localConnected()) return { kind: 'stopped', installed: !!runner()?.installed }
    const link = thisComputer()
    if (link.kind === 'paired') return { kind: 'paired' }
    if (!activeHub() || state.conn !== 'open') return { kind: 'running' }
    if (link.kind === 'unpaired') return { kind: 'unpaired' }
    if (link.kind === 'elsewhere') return { kind: 'elsewhere', hub: link.hub }
    return { kind: 'running' }
  }
  const runnerLine = () => {
    const r = row()
    switch (r.kind) {
      case 'stopped':
        return r.installed ? 'Stopped' : 'Not running'
      case 'pairing':
        return 'Pairing with this hub…'
      case 'running':
        return 'Running on this computer'
      case 'paired':
        return 'Running · paired with this hub'
      case 'unpaired':
        return 'Running offline · not paired with this hub'
      case 'elsewhere':
        return `Running · paired with ${r.hub}`
    }
  }

  const pair = async () => {
    const hub = activeHub()
    if (!hub || pairing()) return
    setPairing(true)
    setError('')
    try {
      const name = thisComputerName()
      const { code } = await createPairingCode(name)
      await d.runner.pair({ hubUrl: hub.url, code, name })
      const deadline = Date.now() + 20000
      while (thisComputer().kind !== 'paired' && Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 250))
      }
      if (thisComputer().kind !== 'paired') {
        setError("Paired, but the runner hasn't reached the hub yet. It keeps trying in the background.")
      }
      await refetchRunner()
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setPairing(false)
    }
  }

  const checkUpdates = async () => {
    setChecking(true)
    setError('')
    try {
      const next = await d.updates.check()
      if (next.status === 'error' && next.error) setError(next.error)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setChecking(false)
    }
  }

  const installUpdate = async () => {
    setInstalling(true)
    setError('')
    try {
      const next = await d.updates.install()
      if (next.status === 'error' && next.error) setError(next.error)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setInstalling(false)
    }
  }

  const updateState = () => desktopUpdate()
  const versionText = () => info()?.version ?? updateState()?.currentVersion ?? '…'
  const updateStatusLine = () => {
    const u = updateState()
    if (!u) return 'Desktop app'
    switch (u.status) {
      case 'checking':
        return 'Checking for updates…'
      case 'available':
        return `Update available · ${versionName(u.availableVersion ?? '').when ?? u.availableVersion ?? ''}`
      case 'downloading':
        return `Downloading update… ${u.progressPct ?? 0}%`
      case 'verifying':
        return 'Verifying release signature…'
      case 'restarting':
        return 'Restarting Corra Desktop…'
      case 'up_to_date':
        return 'Up to date'
      case 'error':
        return u.error || 'Update check failed'
      default:
        return 'Desktop app'
    }
  }
  const updateBusy = () => {
    const s = updateState()?.status
    return installing() || s === 'downloading' || s === 'verifying' || s === 'restarting'
  }

  return (
    <Section title="Desktop" hint="Hub connection, local runner and updates for this desktop app.">
      <Card>
        <div class="flex items-center gap-3 px-3.5 py-3">
          <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
            <Server size={16} />
          </span>
          <div class="min-w-0 flex-1">
            <div class="truncate text-[13.5px] font-medium">{activeHub()?.name ?? 'Offline only'}</div>
            <div class="truncate font-mono text-[12px] text-mute">{activeHub()?.url ?? 'Not connected to a hub'}</div>
          </div>
          <Btn small kind="ghost" onClick={() => openHubSetup()}>
            Change hub
          </Btn>
        </div>

        <div class="flex items-center gap-3 px-3.5 py-3">
          <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
            <Laptop size={16} />
          </span>
          <div class="min-w-0 flex-1">
            <div class="truncate text-[13.5px] font-medium">Local runner</div>
            <div class="truncate text-[12.5px] text-mute">{runnerLine()}</div>
          </div>
          <Switch>
            <Match when={row().kind === 'stopped'}>
              <Btn small kind="ghost" disabled={runnerBusy()} onClick={() => void startRunner()}>
                {runnerBusy() ? 'Starting…' : 'Start'}
              </Btn>
            </Match>
            <Match when={row().kind === 'unpaired' || row().kind === 'pairing'}>
              <Btn
                small
                kind="primary"
                disabled={row().kind === 'pairing'}
                title="Connect this computer to the hub so its threads show on your other devices"
                onClick={() => void pair()}
              >
                {row().kind === 'pairing' ? 'Pairing…' : 'Pair this computer'}
              </Btn>
            </Match>
            <Match when={row().kind === 'elsewhere'}>
              <InlineConfirm label="Pair with this hub" confirmLabel="Move it here" onConfirm={pair} />
            </Match>
            <Match when={runner()?.installed}>
              <Btn small kind="ghost" disabled={runnerBusy()} onClick={() => void restartRunner()}>
                {runnerBusy() ? 'Restarting…' : 'Restart'}
              </Btn>
            </Match>
          </Switch>
        </div>

        <VersionRow
          icon={desktopUpdateReady(updateState()) ? <CircleArrowUp size={16} /> : <MonitorSmartphone size={16} />}
          version={versionText()}
          action={
            <Show
              when={updateState()?.status === 'available'}
              fallback={
                <Show when={!updateBusy()}>
                  <Btn small kind="ghost" class="max-sm:-ml-2.5" disabled={checking()} onClick={() => void checkUpdates()}>
                    {checking() ? 'Checking' : 'Check now'}
                  </Btn>
                </Show>
              }
            >
              <Btn small kind="primary" disabled={installing()} onClick={() => void installUpdate()}>
                Update
              </Btn>
            </Show>
          }
        >
          <span classList={{ 'text-bad': updateState()?.status === 'error' }}>{updateStatusLine()}</span>
        </VersionRow>
      </Card>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}

function Appearance() {
  const options: { value: ThemeChoice; label: string }[] = [
    { value: 'auto', label: 'Auto' },
    { value: 'light', label: 'Light' },
    { value: 'dark', label: 'Dark' },
  ]
  return (
    <Section title="Appearance">
      <div class="inline-flex rounded-lg border border-line p-0.5">
        <For each={options}>
          {(o) => (
            <button
              class="h-7 rounded-md px-3 text-[13px]"
              classList={{ 'bg-ink text-bg font-medium': choice() === o.value, 'text-mute hover:text-ink': choice() !== o.value }}
              aria-pressed={choice() === o.value}
              onClick={() => setChoice(o.value)}
            >
              {o.label}
            </button>
          )}
        </For>
      </div>
    </Section>
  )
}

const AUTO_COMPACT_PRESETS = [
  { value: 200_000, label: '200k' },
  { value: 400_000, label: '400k' },
  { value: 600_000, label: '600k' },
  { value: 1_000_000, label: '1M' },
]

function parseWindowTokens(raw: string): number | null {
  const s = raw
    .trim()
    .replace(/[\s,_]/g, '')
    .toLowerCase()
  let n: number
  if (s.endsWith('k') && /^[1-9][0-9]*$/.test(s.slice(0, -1))) {
    n = Number(s.slice(0, -1)) * 1_000
  } else if (s.endsWith('m') && /^[1-9][0-9]*$/.test(s.slice(0, -1))) {
    n = Number(s.slice(0, -1)) * 1_000_000
  } else if (/^[1-9][0-9]*$/.test(s)) {
    n = Number(s)
  } else {
    return null
  }
  return Number.isSafeInteger(n) && n >= 100_000 ? n : null
}

function AutoCompact() {
  const [draft, setDraft] = createSignal<string | null>(null)
  const [error, setError] = createSignal('')
  const raw = () => state.settings.auto_compact_window
  const parsed = () => {
    const v = raw()
    if (v === 'off' || v === 'never' || v === false) return { mode: 'off' as const, tokens: 400_000 }
    if (typeof v === 'number' && v >= 100_000) return { mode: 'custom' as const, tokens: v }
    if (typeof v === 'string') {
      const n = parseWindowTokens(v)
      if (n !== null) return { mode: 'custom' as const, tokens: n }
    }
    return { mode: 'auto' as const, tokens: 400_000 }
  }
  const mode = () => parsed().mode
  const tokens = () => parsed().tokens
  const shown = () => draft() ?? tokens().toLocaleString('en-US')
  const setValue = async (v: string | number) => {
    setError('')
    try {
      await updateSettings({ auto_compact_window: v })
      setDraft(null)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const setMode = (next: 'auto' | 'custom' | 'off') => {
    if (next === mode()) return
    if (next === 'auto') void setValue('auto')
    else if (next === 'off') void setValue('off')
    else void setValue(tokens())
  }
  const save = () => {
    const n = parseWindowTokens(shown())
    if (n === null) {
      setError('At least 100,000 tokens, like 400000 or 1m.')
      return
    }
    void setValue(n)
  }
  const options = [
    { value: 'auto' as const, label: 'Auto' },
    { value: 'custom' as const, label: 'Custom' },
    { value: 'off' as const, label: 'Off' },
  ]
  return (
    <Section title="Claude auto-compact" hint="When Claude Code compacts an active thread on its own. Applies to idle and new threads.">
      <div class="inline-flex max-w-full flex-wrap rounded-lg border border-line p-0.5">
        <For each={options}>
          {(o) => (
            <button
              class="h-7 rounded-md px-3 text-[13px]"
              classList={{ 'bg-ink text-bg font-medium': mode() === o.value, 'text-mute hover:text-ink': mode() !== o.value }}
              aria-pressed={mode() === o.value}
              onClick={() => setMode(o.value)}
            >
              {o.label}
            </button>
          )}
        </For>
      </div>
      <p class="mt-2 text-[12.5px] text-mute">
        <Show
          when={mode() === 'auto'}
          fallback={
            <Show when={mode() === 'off'} fallback="Capped to each model's context limit. Claude Code compacts shortly before this window.">
              Claude Code won't auto-compact mid-turn. You can still send /compact yourself.
            </Show>
          }
        >
          Claude Code picks the window for each model.
        </Show>
      </p>
      <Show when={mode() === 'custom'}>
        <div class="mt-3 flex flex-wrap items-center gap-1.5">
          <For each={AUTO_COMPACT_PRESETS}>
            {(p) => (
              <button
                type="button"
                class="h-7 rounded-lg border px-2.5 text-[12.5px] tabular-nums"
                classList={{
                  'border-ink bg-ink text-bg font-medium': tokens() === p.value && draft() === null,
                  'border-line bg-raised text-mute hover:border-faint hover:text-ink': tokens() !== p.value || draft() !== null,
                }}
                onClick={() => void setValue(p.value)}
              >
                {p.label}
              </button>
            )}
          </For>
        </div>
        <div class="mt-2.5 flex flex-wrap items-center gap-2 text-[13px]">
          <span>Window</span>
          <input
            aria-label="Claude auto-compact window in tokens"
            class={`${inputClass} w-32 text-right tabular-nums`}
            inputmode="numeric"
            value={shown()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && save()}
          />
          <span class="text-mute">tokens</span>
          <Btn small disabled={draft() === null} onClick={save}>
            Save
          </Btn>
        </div>
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}

function Compaction() {
  const [over, setOver] = createSignal<string | null>(null)
  const [error, setError] = createSignal('')
  const enabled = () => state.settings.compact_idle !== 'never' && state.settings.compact_idle !== false
  const shown = () => over() ?? Number(state.settings.compact_over ?? 200000).toLocaleString('en-US')
  const setEnabled = async (on: boolean) => {
    setError('')
    try {
      await updateSettings({ compact_idle: on ? 'before' : 'never' })
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const save = async () => {
    const v = shown().replace(/[\s,_]/g, '')
    if (!/^[1-9][0-9]{3,}$/.test(v)) {
      setError('A number of tokens, like 200000.')
      return
    }
    setError('')
    try {
      await updateSettings({ compact_over: v })
      setOver(null)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const options = [
    { value: true, label: 'Before the cache expires' },
    { value: false, label: 'Never' },
  ]
  return (
    <Section
      title="Compact idle threads"
      hint="Claude's prompt cache lasts about an hour on a subscription. Compacting an idle long thread shortly before its cache expires keeps the summary cheap."
    >
      <div class="inline-flex max-w-full flex-wrap rounded-lg border border-line p-0.5">
        <For each={options}>
          {(o) => (
            <button
              class="h-7 rounded-md px-3 text-[13px]"
              classList={{ 'bg-ink text-bg font-medium': enabled() === o.value, 'text-mute hover:text-ink': enabled() !== o.value }}
              aria-pressed={enabled() === o.value}
              onClick={() => void setEnabled(o.value)}
            >
              {o.label}
            </button>
          )}
        </For>
      </div>
      <p class="mt-2 text-[12.5px] text-mute">
        <Show when={enabled()} fallback="Threads keep their full history. You can still send /compact yourself.">
          Corra sends /compact to an idle long thread shortly before its cache expires, while the summary is cheap.
        </Show>
      </p>
      <Show when={enabled()}>
        <div class="mt-3 flex flex-wrap items-center gap-2 text-[13px]">
          <span>For threads over</span>
          <input
            class={`${inputClass} w-28 text-right tabular-nums`}
            inputmode="numeric"
            value={shown()}
            onInput={(e) => setOver(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Enter' && void save()}
          />
          <span class="text-mute">tokens</span>
          <Btn small disabled={over() === null} onClick={() => void save()}>
            Save
          </Btn>
        </div>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}

const KINDS = [
  { key: 'needs', label: 'Needs you' },
  { key: 'done', label: 'Finished' },
  { key: 'failed', label: 'Failed' },
]

function Notifications() {
  const [push, { refetch: recheck }] = createResource<PushState>(() => pushState())
  const [busy, setBusy] = createSignal(false)
  const [note, setNote] = createSignal('')
  const kinds = () => (state.settings.notify ?? {}) as Record<string, boolean>
  const setKind = async (k: string, on: boolean) => {
    setNote('')
    try {
      await updateSettings({ notify: { ...kinds(), [k]: on } })
    } catch (e) {
      setNote((e as Error).message)
    }
  }
  const act = async (f: () => Promise<unknown>) => {
    setBusy(true)
    setNote('')
    try {
      await f()
    } catch (e) {
      setNote(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
      await recheck()
    }
  }
  const status = () => {
    switch (push()) {
      case 'desktop':
        return 'Native desktop notifications'
      case 'on':
        return 'On'
      case 'open':
        return 'On while corra is open in a tab'
      case 'blocked':
        return "Blocked in this browser's site settings"
      case 'unsupported':
        return "This browser can't show them"
      case 'off':
        return 'Off'
      default:
        return ''
    }
  }
  return (
    <Section title="Notifications" hint="When a thread needs you, finishes or fails while corra isn't in front of you.">
      <Card>
        <div class="flex items-center gap-3 px-3.5 py-3">
          <span class="flex size-8 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
            <Bell size={15} />
          </span>
          <div class="min-w-0 flex-1">
            <div class="truncate text-[13.5px] font-medium">{push() === 'desktop' ? 'This desktop app' : 'This browser'}</div>
            <div class="text-[12.5px] text-mute">{status()}</div>
            <Show when={push() === 'open'}>
              <div class="mt-0.5 text-[12px] text-faint">{openOnlyReason()}</div>
            </Show>
          </div>
          <Show when={push() === 'desktop'}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act(() => call({ op: 'push_test' }))}>
              Send a test
            </Btn>
          </Show>
          <Show when={push() === 'off'}>
            <Btn small disabled={busy()} onClick={() => void act(turnOn)}>
              Turn on
            </Btn>
          </Show>
          <Show when={push() === 'on' || push() === 'open'}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act(() => call({ op: 'push_test' }))}>
              Send a test
            </Btn>
            <Btn small disabled={busy()} onClick={() => void act(turnOff)}>
              Turn off
            </Btn>
          </Show>
        </div>
        <div class="flex flex-wrap items-center gap-x-5 gap-y-2 px-3.5 py-3 text-[13px]">
          <For each={KINDS}>
            {(k) => (
              <label class="flex items-center gap-1.5">
                <input
                  type="checkbox"
                  class="accent-[var(--accent)]"
                  checked={kinds()[k.key] ?? true}
                  onChange={(e) => void setKind(k.key, e.currentTarget.checked)}
                />
                {k.label}
              </label>
            )}
          </For>
        </div>
      </Card>
      <Show when={note()}>
        <p class="mt-2 text-[12.5px] text-bad">{note()}</p>
      </Show>
    </Section>
  )
}

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1).replace(/([^.])$/, '$1.')

function VersionRow(props: {
  icon: JSX.Element
  tone?: 'warn'
  version: string
  children: JSX.Element
  details?: JSX.Element
  action?: JSX.Element
}) {
  return (
    <div class="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 px-3.5 py-3 sm:grid-cols-[auto_minmax(0,1fr)_auto]">
      <div
        class="flex size-9 shrink-0 items-center justify-center rounded-lg"
        classList={{ 'bg-ink/[0.05] text-mute': !props.tone, 'bg-warn/10 text-warn': props.tone === 'warn' }}
      >
        {props.icon}
      </div>
      <div class="min-w-0">
        <Show
          when={versionName(props.version).when}
          fallback={<div class="truncate font-mono text-[12px] font-medium sm:text-[12.5px]">{props.version}</div>}
        >
          {(when) => (
            <div class="flex min-w-0 items-baseline gap-1.5" title={props.version}>
              <span class="truncate text-[13.5px] font-medium">{when()}</span>
              <span class="shrink-0 font-mono text-[11.5px] text-faint">{versionName(props.version).id}</span>
            </div>
          )}
        </Show>
        <div class="text-[12.5px] text-mute">{props.children}</div>
      </div>
      <div class="col-start-2 mt-1 text-[12.5px] text-mute empty:hidden sm:col-end-4">{props.details}</div>
      <div class="col-start-2 mt-2 empty:hidden sm:col-start-3 sm:row-start-1 sm:mt-0">{props.action}</div>
    </div>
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
  return (
    <Section
      title="Hub version"
      hint="Updates come from corra's releases on GitHub. A version that doesn't start is rolled back automatically."
    >
      <Card>
        <VersionRow
          icon={<Server size={16} />}
          version={info()?.version ?? '…'}
          action={
            <Show when={managed() && !info()?.update && !info()?.trial && !going()}>
              <Btn small kind="ghost" class="max-sm:-ml-2.5" disabled={checking()} onClick={() => void checkNow()}>
                {checking() ? 'Checking' : 'Check now'}
              </Btn>
            </Show>
          }
        >
          <Show
            when={going()}
            fallback={
              <Show when={info()} fallback="Checking…">
                {(i) => <span classList={{ 'text-bad': !!runningLine(i()).bad }}>{runningLine(i()).text}</span>}
              </Show>
            }
          >
            {(g) => (
              <span class="text-ink">
                {g().restarting ? 'Restarting into ' : 'Getting '}
                <span class="font-mono">{g().to}</span>…
              </span>
            )}
          </Show>
        </VersionRow>
        <Show when={update() && !retry()}>
          <VersionRow
            icon={<CircleArrowUp size={16} />}
            version={update()!}
            action={
              <Show when={!going()}>
                <Btn small kind="primary" onClick={() => setPendingSwitch({ to: update()!, back: false })}>
                  Update
                </Btn>
              </Show>
            }
          >
            New version
            <Show when={info()?.changes}>
              {(c) => (
                <>
                  {' · '}
                  <a
                    class="inline-flex items-center gap-0.5 text-ink underline-offset-2 hover:underline"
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
          </VersionRow>
        </Show>
        <Show when={previous()}>
          {(p) => (
            <VersionRow
              icon={<History size={16} />}
              version={p().version}
              action={
                <Show when={!going() && !p().tooOld}>
                  <Btn small onClick={() => setPendingSwitch({ to: p().version, back: p().older })}>
                    {p().older ? 'Roll back' : 'Switch back'}
                  </Btn>
                </Show>
              }
            >
              {p().tooOld ? "Previous version · can't go back past a database change" : 'Previous version'}
            </VersionRow>
          )}
        </Show>
        <Show when={info()?.failed}>
          {(f) => (
            <VersionRow
              icon={<TriangleAlert size={16} />}
              tone="warn"
              version={f().version}
              action={
                <Show when={retry() && !going()}>
                  <Btn small onClick={() => setPendingSwitch({ to: f().version, back: false })}>
                    Try again
                  </Btn>
                </Show>
              }
              details={
                <>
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
                </>
              }
            >
              <span class="text-ink">
                {f().version === info()?.version ? 'Failed its first start, then started again' : 'Didn’t start, so the hub went back'}
              </span>{' '}
              · {when(f().at)}
            </VersionRow>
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
      <p class="mt-2 text-[12.5px] text-bad">{error() || info()?.launcher_error}</p>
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
    <Switch fallback={<MonitorSmartphone size={15} />}>
      <Match when={props.form === 'phone'}>
        <Smartphone size={15} />
      </Match>
      <Match when={props.form === 'tablet'}>
        <Tablet size={15} />
      </Match>
      <Match when={props.form === 'desktop'}>
        <Laptop size={15} />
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
    <Section title="Devices & sessions" hint="Browsers and devices signed in to this hub. Signing one out also ends its notifications.">
      <Card>
        <For each={sessions() ?? []} fallback={<p class="px-3.5 py-3 text-[13px] text-mute">{sessions.loading ? 'Loading…' : 'None.'}</p>}>
          {(s) => (
            <div class="flex items-center gap-3 px-3.5 py-2.5">
              <span class="flex size-8 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
                <DeviceIcon form={s.form} />
              </span>
              <div class="min-w-0 flex-1">
                <div class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
                  <span class="min-w-0 truncate text-[13.5px] font-medium">{s.title}</span>
                  <Show when={s.current}>
                    <span class="shrink-0 rounded-md bg-accent/10 px-1.5 py-0.5 text-[11px] font-medium text-accent">This device</span>
                  </Show>
                </div>
                <div class="text-[12.5px] text-mute">{sessionDetail(s)}</div>
              </div>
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
            </div>
          )}
        </For>
      </Card>
      <Show
        when={code()}
        fallback={
          <Btn small kind="ghost" class="mt-2 -ml-2.5 max-md:h-10" onClick={() => void addDevice()}>
            <QrCode size={14} />
            Add a device
          </Btn>
        }
      >
        <div class="mt-3 flex flex-wrap items-center gap-4 rounded-xl border border-line px-3.5 py-3.5">
          <div
            class="size-36 shrink-0 rounded-lg bg-white p-2 text-black [&_svg]:size-full"
            innerHTML={renderSVG(`${hubOrigin() || location.origin}/#/pair/${code()}`, { border: 0, pixelSize: 6 })}
          />
          <div class="min-w-0 flex-1 basis-56">
            <div class="text-[13.5px] font-medium">Add a device</div>
            <p class="mt-1 text-[12.5px] text-mute">
              Scan this with the phone's camera, or open corra on it, choose Use a pairing code and type the code. It works once, within 10
              minutes.
            </p>
            <div class="num mt-2.5 font-mono text-[18px] tracking-[0.3em]">{code()}</div>
            <Btn small kind="ghost" class="mt-2 -ml-2.5 max-md:h-10" onClick={() => (setCode(''), void refetch())}>
              Done
            </Btn>
          </div>
        </div>
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}
