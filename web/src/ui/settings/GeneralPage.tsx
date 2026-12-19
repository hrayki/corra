import { For, Show, createResource, createSignal } from 'solid-js'
import { call } from '../../lib/transport'
import { hubConnected, state } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Smartphone from 'lucide-solid/icons/smartphone'
import { ThemePicker } from './ThemePicker'
import { Menu } from '../menus'
import { openOnlyReason, pushState, turnOff, turnOn, type PushState } from '../../lib/notify'
import { Btn, inputClass } from '../controls'
import { Card, IconBox, Page, Problem, Row, Section } from '../kit'
import { DaysField } from './shared'
import { Segmented, Toggle } from '../controls'
import type { AutoCompact as AutoCompactSetting } from '../../proto/AutoCompact'
import type { SettingChange } from '../../proto/SettingChange'
import type { NotifyKinds } from '../../proto/NotifyKinds'
import type { Compaction } from '../../proto/Compaction'
import { useAction } from '../../lib/action'

export function GeneralPage() {
  const hubUp = () => hubConnected()
  return (
    <Page title="General">
      <Section title="Appearance">
        <Card>
          <ThemePicker />
        </Card>
      </Section>
      <Show when={hubUp()}>
        <Notifications />
        <Threads />
        <Machines />
        <Phone />
      </Show>
    </Page>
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
                  data-ui="input"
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
                  data-ui="button"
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
              data-ui="input"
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
        data-ui="input"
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

const MIN_IDLE_MINUTES = 1
const MAX_IDLE_MINUTES = 24 * 60

function Machines() {
  const [error, setError] = createSignal('')
  const { run, clear } = useAction(setError)
  const saved = () => state.settings?.idle_minutes ?? 15
  const [draft, setDraft] = createSignal<string | null>(null)
  const shown = () => draft() ?? String(saved())
  const commit = async () => {
    const raw = draft()
    if (raw === null) return
    const value = raw.trim()
    const minutes = /^[1-9][0-9]*$/.test(value) ? Number(value) : NaN
    if (!Number.isSafeInteger(minutes) || minutes < MIN_IDLE_MINUTES || minutes > MAX_IDLE_MINUTES) {
      setError(`A whole number of minutes from ${MIN_IDLE_MINUTES} to ${MAX_IDLE_MINUTES}.`)
      return
    }
    clear()
    if (minutes === saved()) {
      setDraft(null)
      return
    }
    return run(async () => {
      await updateSettings({ idle_minutes: minutes })
      setDraft(null)
    })
  }
  return (
    <Section title="Machines">
      <Card>
        <Row
          title="Sleep idle machines"
          detail="Cloud machines and the Android phone stay awake this long when idle. An open thread or a waiting question keeps a machine an hour; one awake only to compact, 2 minutes."
        >
          <span class="text-mute">after</span>
          <input
            data-ui="input"
            aria-label="Sleep idle machines after minutes"
            class={`${inputClass} w-16 text-right tabular-nums max-md:h-10`}
            inputmode="numeric"
            value={shown()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onBlur={() => void commit()}
            onKeyDown={(e) => e.key === 'Enter' && void commit()}
          />
          <span class="text-mute">minutes</span>
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

const PHONE_SIZES = ['4x8', '4x16', '4x32', '8x32', '8x64']
const phoneSizeLabel = (size: string) => {
  const [cpu, memory] = size.split('x')
  return `${cpu} CPUs, ${memory} GB`
}

function Phone() {
  const { run, busy, error } = useAction()
  const on = () => state.settings?.phone ?? false
  const size = () => state.settings?.phone_size ?? '4x8'
  const set = (change: SettingChange) => run(() => updateSettings(change))
  return (
    <Section title="Android phone" hint="One Android 14 phone for the whole hub. Threads get the phone tools while it is on.">
      <Card>
        <Row
          icon={
            <IconBox>
              <Smartphone size={16} />
            </IconBox>
          }
          title="Android phone"
          detail="Turning it off deletes the phone machine and its apps."
        >
          <Toggle label="Android phone" on={on()} disabled={busy()} onChange={(v) => void set({ phone: v })} />
        </Row>
        <Show when={on()}>
          <Row title="Size" detail="An Android emulator needs at least 8 GB of memory. 4 CPUs and 8 GB is the default.">
            <Menu
              label="The phone's size"
              class="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint"
              items={PHONE_SIZES.map((s) => ({
                label: phoneSizeLabel(s),
                checked: s === size(),
                onSelect: () => void set({ phone_size: s }),
              }))}
            >
              <span>{phoneSizeLabel(size())}</span>
              <ChevronDown size={13} class="text-faint" />
            </Menu>
          </Row>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
