import { For, Show, createMemo, createSignal, untrack } from 'solid-js'
import TrashIcon from '~glyph/trash'
import Undo2 from '~glyph/arrow-u-up-left'
import { state } from '../../lib/state'
import { call } from '../../lib/transport'
import { compactsWhen } from '../../lib/compaction'
import { agoText } from '../../lib/format'
import { updateSettings } from '../../lib/hub'
import { useAction } from '../../lib/action'
import { changeThread } from '../../lib/changeThread'
import type { AutoCompact } from '../../proto/AutoCompact'
import type { HubSettings } from '../../proto/HubSettings'
import type { Thread } from '../../proto/Thread'
import { projectLabel } from '../../lib/machines'
import { computers, needsBringing } from '../../lib/outside'
import { Btn, InlineConfirm, Pick, Toggle } from '../controls'
import { Card, Fold, Line, Page, Problem, Section, Setting } from '../kit'
import { ThreadsOutside } from './ThreadsOutside'
import { counted, wholeNumber, withCurrent } from './shared'

export function ThreadsPage() {
  const outsideFirst = untrack(() => computers().some(needsBringing))
  return (
    <Page title="Threads">
      <Show when={outsideFirst}>
        <ThreadsOutside />
      </Show>
      <Show when={state.settings}>
        {(settings) => (
          <>
            <Behaviour settings={settings()} />
            <Trash settings={settings()} />
          </>
        )}
      </Show>
      <Show when={!outsideFirst}>
        <ThreadsOutside />
      </Show>
    </Page>
  )
}

const SIZES = [200_000, 400_000, 600_000, 1_000_000]
const LEAST_WINDOW = 100_000
const LEAST_IDLE = 1_000
const MOST = Number.MAX_SAFE_INTEGER

function tokensText(n: number): string {
  if (n % 1_000_000 === 0) return `${n / 1_000_000}M tokens`
  if (n % 1_000 === 0) return `${n / 1_000}k tokens`
  return `${n.toLocaleString('en-US')} tokens`
}

function tokenCount(raw: string, least: number): number | undefined {
  const m = raw.trim().match(/^([0-9][0-9\s,_]*)([km]?)$/i)
  if (!m) return undefined
  const n = wholeNumber(m[1], 1, MOST)
  const unit = m[2].toLowerCase()
  const total = n && n * (unit === 'm' ? 1_000_000 : unit === 'k' ? 1_000 : 1)
  return total && total >= least && Number.isSafeInteger(total) ? total : undefined
}

const FULL = 'When nearly full'
const NEVER = 'Never'

function windowText(v: AutoCompact): string {
  return v === 'auto' ? FULL : v === 'off' ? NEVER : `At ${tokensText(v.tokens)}`
}

function Behaviour(props: { settings: HubSettings }) {
  const [error, setError] = createSignal('')
  const window = () => props.settings.auto_compact_window
  const windowTokens = () => {
    const v = window()
    return typeof v === 'object' ? v.tokens : undefined
  }
  const idleText = (n: number) => `Over ${tokensText(n)}`
  const setIdle = async (over: number | null) => {
    if (over === null) return updateSettings({ compact_idle: false })
    if (over !== props.settings.compact_over) await updateSettings({ compact_over: over })
    if (!props.settings.compact_idle) await updateSettings({ compact_idle: true })
  }
  return (
    <Section title="While they run">
      <Card>
        <Setting
          name="Compact long threads"
          about={
            <>
              <p>Summarizes a thread to make room. A model with a smaller context than your size compacts sooner.</p>
              <dl class="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1">
                <For each={state.harnesses}>
                  {(h) => (
                    <>
                      <dt class="font-medium text-ink">{h.name}</dt>
                      <dd>{compactsWhen(h, props.settings)}</dd>
                    </>
                  )}
                </For>
              </dl>
            </>
          }
        >
          <Pick<AutoCompact>
            label="Compact long threads"
            shown={windowText(window())}
            choices={[
              { label: FULL, value: 'auto' },
              ...withCurrent(SIZES, windowTokens()).map((tokens) => ({ label: `At ${tokensText(tokens)}`, value: { tokens } })),
              { label: NEVER, value: 'off' },
            ]}
            other={{
              unit: 'tokens',
              start: (windowTokens() ?? 400_000).toLocaleString('en-US'),
              read: (raw) => {
                const tokens = tokenCount(raw, LEAST_WINDOW)
                return tokens ? { tokens } : undefined
              },
              wrong: 'At least 100,000 tokens, like 400000 or 1m.',
            }}
            save={(v) => updateSettings({ auto_compact_window: v })}
            onError={setError}
          />
        </Setting>
        <Setting
          name="Compact idle threads"
          about="Summarizes a big idle thread just before its prompt cache expires, while that's still cheap."
        >
          <Pick<number | null>
            label="Compact idle threads"
            shown={props.settings.compact_idle ? idleText(props.settings.compact_over) : NEVER}
            choices={[
              ...withCurrent([100_000, 200_000, 400_000], props.settings.compact_over).map((n) => ({ label: idleText(n), value: n })),
              { label: NEVER, value: null },
            ]}
            other={{
              unit: 'tokens',
              start: props.settings.compact_over.toLocaleString('en-US'),
              read: (raw) => tokenCount(raw, LEAST_IDLE),
              wrong: 'At least 1,000 tokens, like 200000.',
            }}
            save={setIdle}
            onError={setError}
          />
        </Setting>
        <Setting name="Resume after a usage limit" about="Continues a thread a minute after its usage limit resets.">
          <Resume on={props.settings.auto_resume} onError={setError} />
        </Setting>
        <Setting name="Settle idle threads" about="Moves a thread to Settled at the bottom of the sidebar once it's been idle this long.">
          <Days
            label="Settle idle threads"
            days={props.settings.auto_settle_days}
            usual={[1, 3, 7, 14, 30]}
            save={(v) => updateSettings({ auto_settle_days: v })}
            onError={setError}
          />
        </Setting>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function Resume(props: { on: boolean; onError: (e: string) => void }) {
  const { run, busy } = useAction((e) => props.onError(e))
  return (
    <Toggle
      label="Resume after a usage limit"
      on={props.on}
      disabled={busy()}
      onChange={(v) => void run(() => updateSettings({ auto_resume: v }))}
    />
  )
}

const daysText = (n: number | null) => (n === null ? NEVER : `After ${counted(n, 'day')}`)

function Days(props: {
  label: string
  days: number | null
  usual: number[]
  save: (days: number | null) => Promise<unknown>
  onError: (e: string) => void
}) {
  return (
    <Pick<number | null>
      label={props.label}
      shown={daysText(props.days)}
      choices={[...withCurrent(props.usual, props.days), null].map((n) => ({ label: daysText(n), value: n }))}
      other={{
        unit: 'days',
        start: String(props.days ?? ''),
        read: (raw) => wholeNumber(raw, 1, 36_500),
        wrong: 'A whole number of days, 1 or more.',
      }}
      save={props.save}
      onError={props.onError}
    />
  )
}

function Trash(props: { settings: HubSettings }) {
  const [error, setError] = createSignal('')
  const [open, setOpen] = createSignal(false)
  const threads = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => t.hidden_at)
      .sort((a, b) => (b.hidden_at ?? 0) - (a.hidden_at ?? 0)),
  )
  return (
    <Section title="Trash">
      <Card>
        <Setting name="Delete for good">
          <Days
            label="Delete trashed threads for good"
            days={props.settings.retention_days}
            usual={[7, 10, 30, 90]}
            save={(v) => updateSettings({ retention_days: v })}
            onError={setError}
          />
        </Setting>
        <Show when={threads().length} fallback={<Line name="In the trash" value="Nothing" />}>
          <Fold name="In the trash" value={counted(threads().length, 'thread')} open={open()} onToggle={() => setOpen(!open())}>
            <For each={threads()}>{(t) => <Trashed t={t} onError={setError} />}</For>
          </Fold>
        </Show>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function Trashed(props: { t: Thread; onError: (e: string) => void }) {
  const { run, busy } = useAction((e) => props.onError(e))
  return (
    <div class="flex min-h-12 flex-wrap items-center justify-end gap-x-3 gap-y-1 px-4 py-1.5">
      <div class="min-w-0 flex-1 basis-40">
        <div class="truncate text-[13px] font-medium" title={props.t.title}>
          {props.t.title}
        </div>
        <div class="truncate text-[12px] text-mute">
          {projectLabel(props.t.project) ?? 'No project'} · {agoText(props.t.hidden_at ?? 0)}
        </div>
      </div>
      <div class="flex items-center gap-1">
        <Btn
          small
          kind="ghost"
          class="max-md:h-10"
          disabled={busy()}
          onClick={() => void run(() => changeThread(props.t.id, { hidden: false }))}
        >
          <Undo2 size={14} />
          Restore
        </Btn>
        <InlineConfirm
          label="Delete forever"
          icon={<TrashIcon size={15} />}
          danger
          class="max-md:h-10"
          onConfirm={() => run(() => call({ op: 'delete_thread', thread: props.t.id }))}
        />
      </div>
    </div>
  )
}
