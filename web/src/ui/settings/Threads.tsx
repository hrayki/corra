import { For, Show, createSignal } from 'solid-js'
import { state } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import { Segmented, Toggle, inputClass } from '../controls'
import { Card, Problem, Row, Section } from '../kit'
import { DaysField, FlashNote, useFlash } from './shared'
import { useAction } from '../../lib/action'
import type { AutoCompact as AutoCompactSetting } from '../../proto/AutoCompact'
import type { Compaction } from '../../proto/Compaction'

function harnessNames(pick: (c: Compaction) => boolean, last: 'and' | 'or'): string {
  const list = state.harnesses.filter((h) => pick(h.compaction)).map((h) => h.name)
  return list.length < 2 ? (list[0] ?? '') : `${list.slice(0, -1).join(', ')} ${last} ${list[list.length - 1]}`
}

function autoCompactDetail(): string {
  const both = harnessNames((c) => c.auto_window && c.auto_off, 'and')
  const windowOnly = harnessNames((c) => c.auto_window && !c.auto_off, 'and')
  const offOnly = harnessNames((c) => !c.auto_window && c.auto_off, 'and')
  const neither = harnessNames((c) => !c.auto_window && !c.auto_off, 'and')
  const parts = ['Compacts a long thread on its own.']
  if (both) parts.push(`Custom and Off apply to ${both}.`)
  if (windowOnly)
    parts.push(`Custom applies to ${windowOnly}: larger windows widen its context window, capped at 784,800. Off doesn't change it.`)
  if (offOnly) parts.push(`Off applies to ${offOnly}; Custom doesn't.`)
  if (neither) parts.push(`${neither} keeps its own compaction, unchanged by Custom and Off.`)
  if (!both && !windowOnly && !offOnly && !neither) parts.push('Custom and Off apply where supported.')
  return parts.join(' ')
}

function idleDetail(): string {
  const which = harnessNames((c) => !!c.command && !!c.cache_minutes, 'or')
  return `Sends /compact to a ${which ? `${which} ` : ''}thread just before its prompt cache expires, while the summary is cheap.`
}

export function Threads() {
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
  const flash = useFlash()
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
    const ok = await run(async () => {
      await updateSettings({ auto_compact_window: v })
      setDraft(null)
    })
    if (ok) flash.flash()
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
        <FlashNote show={flash.on()} />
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
      <span class="text-mute" classList={{ 'opacity-40': !enabled() }}>
        tokens
      </span>
      <Toggle label="Compact idle threads" on={enabled()} onChange={(v) => void setEnabled(v)} />
    </Row>
  )
}

function AutoResume(props: { onError: (e: string) => void }) {
  const { run } = useAction(props.onError)
  const on = () => state.settings?.auto_resume !== false
  const set = (v: boolean) => run(() => updateSettings({ auto_resume: v }))
  return (
    <Row title="Auto-resume after usage limit" detail="Continues a thread a minute after its usage limit resets.">
      <Toggle label="Auto-resume after usage limit" on={on()} onChange={(v) => void set(v)} />
    </Row>
  )
}
