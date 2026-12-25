import { test } from 'node:test'
import assert from 'node:assert/strict'
import { activeWindows, limitColumns, limitPools, limitedNow, windowDurationMs } from '../src/lib/usage.ts'
import type { AgentUsage } from '../src/proto/AgentUsage.ts'
import type { UsageWindow } from '../src/proto/UsageWindow.ts'

const now = 1_775_880_000_000

const sample = (overrides: Partial<AgentUsage> = {}): AgentUsage => ({
  agent: 'claude',
  updated_at: now - 120_000,
  windows: [
    { key: 'five_hour', label: '5-hour', used_pct: 42, resets_at: now + 2 * 3600_000 + 15 * 60_000, blocked: false },
    { key: 'seven_day', label: 'Weekly', used_pct: 18, resets_at: now + 3 * 86_400_000, blocked: false },
  ],
  refreshable: true,
  complete: false,
  ...overrides,
})

test('expired windows auto-reset instead of staying blocked or stale', () => {
  const usage = sample({
    windows: [
      { key: 'five_hour', label: '5-hour', used_pct: 100, resets_at: now - 1000, blocked: true },
      { key: 'seven_day', label: 'Weekly', used_pct: 25, resets_at: now + 86_400_000, blocked: false },
      { key: 'quota', label: 'Quota', used_pct: 100, resets_at: now - 1000, blocked: true, detail: 'Out of quota' },
    ],
  })
  const active = activeWindows(usage, now)
  assert.equal(active.length, 2)
  assert.equal(active[0].key, 'five_hour')
  assert.equal(active[0].used_pct, 0)
  assert.equal(active[0].blocked, false)
  assert.equal(active[0].resets_at, undefined)
  assert.equal(limitedNow(usage, now), false)
  const blocked = sample({ windows: [{ key: 'five_hour', label: '5-hour', used_pct: 100, resets_at: now + 600_000, blocked: true }] })
  assert.equal(limitedNow(blocked, now), true)
})

test('every window an agent reports gets its duration', () => {
  const resets = Date.UTC(2027, 0, 17)
  const [hours5, week, month] = [5 * 3600_000, 7 * 86_400_000, 31 * 86_400_000]
  const cases: [string, number, string?][] = [
    ['five_hour', hours5],
    ['seven_day_overage_included', week],
    ['gemini-5h', hours5],
    ['3p-weekly', week],
    ['plan.seven_day', week],
    ['monthly', month],
    ['primary', hours5],
    ['secondary', week],
    ['codex-primary', hours5],
    ['codex.secondary', week],
    ['primary', week, 'Weekly'],
    ['window-300m', hours5, 'Primary'],
    ['window-10080m', week, 'Secondary'],
  ]
  for (const [key, want, label] of cases) assert.equal(windowDurationMs(key, resets, label), want, `${key} ${label ?? ''}`)
})

const HOUR = 3600_000
const DAY = 24 * HOUR
const win = (key: string, label: string, used_pct: number, left: number, blocked = false): UsageWindow => ({
  key,
  label,
  used_pct,
  resets_at: now + left,
  blocked,
})

test('every harness lands in the same columns, and only a second pool of models gets its own name', () => {
  const claude = [
    win('five_hour', '5-hour', 62, HOUR),
    win('seven_day', 'Weekly', 19, 5 * DAY),
    win('seven_day_overage_included', 'Weekly (Fable)', 40, 5 * DAY),
  ]
  const gemini = [win('gemini-5h', 'Gemini · 5-hour', 13, 4 * HOUR), win('gemini-weekly', 'Gemini · Weekly', 67, 4 * DAY)]
  const other = [win('3p-5h', 'Claude/GPT · 5-hour', 44, 2 * HOUR), win('3p-weekly', 'Claude/GPT · Weekly', 90, 2 * DAY)]
  const go = [
    win('five_hour', 'Go · 5-hour', 0, 5 * HOUR),
    win('seven_day', 'Go · Weekly', 3, 6 * DAY),
    win('monthly', 'Go · Monthly', 50, 26 * DAY),
  ]
  const codex = [win('primary', '5-hour', 0, 5 * HOUR), win('secondary', 'Weekly', 74, 4 * DAY)]
  const shown = (windows: UsageWindow[]) =>
    limitPools(windows, now).map((p) => [p.name, Object.fromEntries(Object.entries(p.cells).map(([head, w]) => [head, w.used_pct]))])

  assert.deepEqual(limitColumns([...go, ...claude, ...gemini, ...codex], now), ['5-hour', 'Week', 'Month'])
  assert.deepEqual(shown(claude), [
    ['', { '5-hour': 62, Week: 19 }],
    ['Fable', { Week: 40 }],
  ])
  assert.deepEqual(shown(gemini), [['', { '5-hour': 13, Week: 67 }]])
  assert.deepEqual(shown([...gemini, ...other]), [
    ['Gemini', { '5-hour': 13, Week: 67 }],
    ['Claude/GPT', { '5-hour': 44, Week: 90 }],
  ])
  assert.deepEqual(shown(go), [['', { '5-hour': 0, Week: 3, Month: 50 }]])
  assert.deepEqual(shown(codex), [['', { '5-hour': 0, Week: 74 }]])
})
