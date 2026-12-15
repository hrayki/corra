import { For, Match, Show, Switch, createResource, createSignal } from 'solid-js'
import Laptop from 'lucide-solid/icons/laptop'
import MonitorSmartphone from 'lucide-solid/icons/monitor-smartphone'
import Server from 'lucide-solid/icons/server'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import { call } from '../../lib/transport'
import { localConnected, state, thisComputer, thisComputerName } from '../../lib/state'
import { openHubSetup } from '../../lib/connect'
import { updateSettings } from '../../lib/hub'
import { createPairingCode } from '../../lib/machines'
import { desktop } from '../../lib/bridge'
import { desktopUpdate, desktopUpdateReady } from '../../lib/desktop'
import { choice, setChoice, type ThemeChoice } from '../../lib/theme'
import { versionName } from '../../lib/hubversion'
import { openOnlyReason, pushState, turnOff, turnOn, type PushState } from '../../lib/notify'
import { Btn, inputClass } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { DaysField } from './shared'
import { Dot } from '../status'
import { InlineConfirm, Segmented, Toggle } from '../controls'
import type { Tone } from '../../lib/status'
import type { AutoCompact as AutoCompactSetting } from '../../proto/AutoCompact'
import type { NotifyKinds } from '../../proto/NotifyKinds'
import type { Compaction } from '../../proto/Compaction'
import { useAction, type Action } from '../../lib/action'

export function GeneralPage() {
  const hubUp = () => state.conn === 'open'
  return (
    <Page title="General">
      <Section title="Appearance">
        <Card>
          <Theme />
        </Card>
      </Section>
      <Show when={hubUp()}>
        <Notifications />
        <Threads />
      </Show>
      <Show when={desktop()}>
        <DesktopApp />
      </Show>
    </Page>
  )
}

function Theme() {
  const options: { value: ThemeChoice; label: string }[] = [
    { value: 'auto', label: 'Auto' },
    { value: 'light', label: 'Light' },
    { value: 'dark', label: 'Dark' },
  ]
  return (
    <Row title="Theme">
      <Segmented label="Theme" value={choice()} options={options} onChange={setChoice} />
    </Row>
  )
}

const KINDS: { key: keyof NotifyKinds; label: string }[] = [
  { key: 'needs', label: 'Needs you' },
  { key: 'done', label: 'Finishes' },
  { key: 'failed', label: 'Fails' },
]

function Notifications() {
  const [push, { refetch: recheck }] = createResource<PushState>(() => pushState())
  const { run, busy, error: note } = useAction()
  const kinds = (): NotifyKinds => state.settings?.notify ?? { needs: true, done: true, failed: true }
  const setKind = (k: keyof NotifyKinds, on: boolean) => run(() => updateSettings({ notify: { ...kinds(), [k]: on } }))
  const act = async (f: () => Promise<unknown>) => {
    await run(f)
    await recheck()
  }
  const on = () => push() === 'on' || push() === 'open'
  const stuck = () => push() === 'blocked' || push() === 'unsupported'
  const reason = () => {
    switch (push()) {
      case 'open':
        return openOnlyReason()
      case 'blocked':
        return "Blocked in this browser's site settings."
      case 'unsupported':
        return "This browser can't show notifications."
      default:
        return ''
    }
  }
  return (
    <Section title="Notifications">
      <Card>
        <Row title={push() === 'desktop' ? 'This app' : 'This browser'} detail={reason() || undefined}>
          <Show when={push() === 'desktop' || on()}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act(() => call({ op: 'push_test' }))}>
              Send a test
            </Btn>
          </Show>
          <Show when={push() !== 'desktop'}>
            <Toggle
              label="Notifications in this browser"
              on={on()}
              disabled={busy() || !push() || stuck()}
              onChange={(v) => void act(v ? turnOn : turnOff)}
            />
          </Show>
        </Row>
        <Row title="When a thread">
          <For each={KINDS}>
            {(k) => (
              <label class="flex h-7 cursor-pointer items-center gap-1.5 max-md:h-10">
                <input
                  type="checkbox"
                  class="size-3.5 accent-[var(--accent)]"
                  checked={kinds()[k.key]}
                  onChange={(e) => void setKind(k.key, e.currentTarget.checked)}
                />
                {k.label}
              </label>
            )}
          </For>
        </Row>
      </Card>
      <Problem text={note()} />
    </Section>
  )
}

function harnessNames(pick: (c: Compaction) => boolean, last: 'and' | 'or'): string {
  const list = state.harnesses.filter((h) => pick(h.compaction)).map((h) => h.name)
  return list.length < 2 ? (list[0] ?? '') : `${list.slice(0, -1).join(', ')} ${last} ${list[list.length - 1]}`
}

function autoCompactDetail(): string {
  const custom = harnessNames((c) => c.auto_window, 'and')
  const off = harnessNames((c) => c.auto_off, 'and')
  return custom && off
    ? `Compacts a long thread on its own. Custom applies to ${custom}, Off to ${off}.`
    : 'Compacts a long thread on its own.'
}

function idleDetail(): string {
  const which = harnessNames((c) => !!c.command && !!c.cache_minutes, 'or')
  return `Sends /compact to a ${which ? `${which} ` : ''}thread just before its prompt cache expires, while the summary is cheap.`
}

function Threads() {
  const [error, setError] = createSignal('')
  return (
    <Section title="Threads">
      <Card>
        <AutoCompact onError={setError} />
        <CompactIdle onError={setError} />
        <AutoResume onError={setError} />
        <Row title="Auto-settle idle threads" detail="Leave blank to never settle them.">
          <span class="text-mute">after</span>
          <DaysField
            label="Auto-settle idle threads after days"
            saved={state.settings?.auto_settle_days ?? null}
            invalid="A whole number of days, or blank to never auto-settle."
            save={(v) => updateSettings({ auto_settle_days: v })}
            onError={setError}
          />
          <span class="text-mute">days</span>
        </Row>
      </Card>
      <Problem text={error()} />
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

type CompactMode = 'auto' | 'custom' | 'off'

function AutoCompact(props: { onError: (e: string) => void }) {
  const { run } = useAction(props.onError)
  const [draft, setDraft] = createSignal<string | null>(null)
  const parsed = (): { mode: CompactMode; tokens: number } => {
    const v = state.settings?.auto_compact_window ?? 'auto'
    if (v === 'off') return { mode: 'off', tokens: 400_000 }
    if (v === 'auto') return { mode: 'auto', tokens: 400_000 }
    return { mode: 'custom', tokens: v.tokens }
  }
  const mode = () => parsed().mode
  const tokens = () => parsed().tokens
  const shown = () => draft() ?? tokens().toLocaleString('en-US')
  const setValue = async (v: AutoCompactSetting) => {
    return run(async () => {
      await updateSettings({ auto_compact_window: v })
      setDraft(null)
    })
  }
  const setMode = (next: CompactMode) => {
    if (next === mode()) return
    void setValue(next === 'custom' ? { tokens: tokens() } : next)
  }
  const commit = () => {
    const d = draft()
    if (d === null) return
    const n = parseWindowTokens(d)
    if (n === null) {
      props.onError('At least 100,000 tokens, like 400000 or 1m.')
      return
    }
    if (n === tokens()) setDraft(null)
    else void setValue({ tokens: n })
  }
  const options: { value: CompactMode; label: string }[] = [
    { value: 'auto', label: 'Auto' },
    { value: 'custom', label: 'Custom' },
    { value: 'off', label: 'Off' },
  ]
  return (
    <>
      <Row title="Auto-compact" detail={autoCompactDetail()}>
        <Segmented label="Auto-compact" value={mode()} options={options} onChange={setMode} />
      </Row>
      <Show when={mode() === 'custom'}>
        <div class="flex flex-wrap items-center gap-x-3 gap-y-2 bg-panel px-4 py-3 text-[13px]">
          <span class="text-mute">Window</span>
          <div class="flex flex-wrap gap-1.5">
            <For each={AUTO_COMPACT_PRESETS}>
              {(p) => (
                <button
                  type="button"
                  class="h-7 rounded-lg border px-2.5 text-[12.5px] tabular-nums"
                  classList={{
                    'border-ink bg-ink font-medium text-bg': tokens() === p.value && draft() === null,
                    'border-line bg-raised text-mute hover:border-faint hover:text-ink': tokens() !== p.value || draft() !== null,
                  }}
                  aria-pressed={tokens() === p.value && draft() === null}
                  onClick={() => void setValue({ tokens: p.value })}
                >
                  {p.label}
                </button>
              )}
            </For>
          </div>
          <div class="ml-auto flex items-center gap-2">
            <input
              aria-label="Auto-compact window in tokens"
              class={`${inputClass} w-32 text-right tabular-nums`}
              inputmode="numeric"
              value={shown()}
              onInput={(e) => setDraft(e.currentTarget.value)}
              onBlur={commit}
              onKeyDown={(e) => e.key === 'Enter' && commit()}
            />
            <span class="text-mute">tokens</span>
          </div>
        </div>
      </Show>
    </>
  )
}

function CompactIdle(props: { onError: (e: string) => void }) {
  const { run } = useAction(props.onError)
  const [over, setOver] = createSignal<string | null>(null)
  const enabled = () => state.settings?.compact_idle !== false
  const saved = () => state.settings?.compact_over ?? 200000
  const shown = () => over() ?? saved().toLocaleString('en-US')
  const setEnabled = async (on: boolean) => {
    return run(async () => {
      await updateSettings({ compact_idle: on })
    })
  }
  const commit = async () => {
    const d = over()
    if (d === null) return
    const v = d.replace(/[\s,_]/g, '')
    if (!/^[1-9][0-9]{3,}$/.test(v)) {
      props.onError('A number of tokens, like 200000.')
      return
    }
    if (Number(v) === saved()) {
      setOver(null)
      return
    }
    return run(async () => {
      await updateSettings({ compact_over: Number(v) })
      setOver(null)
    })
  }
  return (
    <Row title="Compact idle threads" detail={idleDetail()}>
      <span class="text-mute" classList={{ 'opacity-40': !enabled() }}>
        over
      </span>
      <input
        aria-label="Compact idle threads over this many tokens"
        class={`${inputClass} w-28 text-right tabular-nums disabled:opacity-40`}
        inputmode="numeric"
        disabled={!enabled()}
        value={shown()}
        onInput={(e) => setOver(e.currentTarget.value)}
        onBlur={() => void commit()}
        onKeyDown={(e) => e.key === 'Enter' && void commit()}
      />
      <span class="mr-2 text-mute" classList={{ 'opacity-40': !enabled() }}>
        tokens
      </span>
      <Toggle label="Compact idle threads" on={enabled()} onChange={(v) => void setEnabled(v)} />
    </Row>
  )
}

function AutoResume(props: { onError: (e: string) => void }) {
  const { run } = useAction(props.onError)
  const on = () => state.settings?.auto_resume !== false
  const set = async (v: boolean) => {
    return run(async () => {
      await updateSettings({ auto_resume: v })
    })
  }
  return (
    <Row title="Auto-resume after usage limit" detail="Continues a thread a minute after its usage limit resets.">
      <Toggle label="Auto-resume after usage limit" on={on()} onChange={(v) => void set(v)} />
    </Row>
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
    if (pairing.busy()) return { kind: 'pairing' }
    if (!localConnected()) return { kind: 'stopped', installed: !!runner()?.installed }
    const link = thisComputer()
    if (link.kind === 'paired') return { kind: 'paired' }
    if (!activeHub() || state.conn !== 'open') return { kind: 'running' }
    if (link.kind === 'unpaired') return { kind: 'unpaired' }
    if (link.kind === 'elsewhere') return { kind: 'elsewhere', hub: link.hub }
    return { kind: 'running' }
  }

  const pair = async () => {
    const hub = activeHub()
    if (!hub || pairing.busy()) return
    await pairing.run(async () => {
      const name = thisComputerName()
      const { code } = await createPairingCode(name)
      await d.runner.pair({ hubUrl: hub.url, code, name })
      const deadline = Date.now() + 20000
      while (thisComputer().kind !== 'paired' && Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 250))
      }
      await refetchRunner()
      if (thisComputer().kind !== 'paired')
        throw new Error("Paired, but the runner hasn't reached the hub yet. It keeps trying in the background.")
    })
  }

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
          <Btn small onClick={() => openHubSetup()}>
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
          detail={<Dot {...runnerStatus(row())} />}
        >
          <Switch>
            <Match when={row().kind === 'stopped'}>
              <Btn small disabled={runnerBusy()} onClick={() => void runnerAction(() => d.runner.start())}>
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
              <InlineConfirm label="Pair with this hub" kind="plain" confirmLabel="Move it here" onConfirm={pair} />
            </Match>
            <Match when={runner()?.installed}>
              <Btn small disabled={runnerBusy()} onClick={() => void runnerAction(() => d.runner.restart())}>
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
                    <span class="shrink-0 font-mono text-[11.5px] text-faint">{versionParts().id}</span>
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
                <Btn small kind="ghost" disabled={checking.busy()} onClick={() => void updateAction(checking, () => d.updates.check())}>
                  {checking.busy() ? 'Checking…' : 'Check now'}
                </Btn>
              </Show>
            }
          >
            <Btn small kind="primary" disabled={installing.busy()} onClick={() => void updateAction(installing, () => d.updates.install())}>
              Update
            </Btn>
          </Show>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
