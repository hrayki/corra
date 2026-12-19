import { test } from 'node:test'
import assert from 'node:assert/strict'
import { activeWindows, formatReset, formatUpdatedAgo, limitedNow, windowPace } from '../src/lib/usage.ts'
import type { AgentUsage } from '../src/proto/AgentUsage.ts'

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
})

test('a per-model window leaves once its week resets', () => {
  const usage = sample({
    windows: [
      { key: 'seven_day', label: 'Weekly', used_pct: 30, resets_at: now - 1000, blocked: false },
      { key: 'seven_day_overage_included', label: 'Weekly (Fable)', used_pct: 40, resets_at: now - 1000, blocked: false },
      { key: 'seven_day_opus', label: 'Weekly (Opus)', used_pct: 5, resets_at: now + 86_400_000, blocked: false },
    ],
  })
  assert.deepEqual(
    activeWindows(usage, now).map((w) => [w.key, w.used_pct]),
    [
      ['seven_day', 0],
      ['seven_day_opus', 5],
    ],
  )
})

test('limitedNow reflects only active blocked windows for that agent', () => {
  const blocked = sample({
    windows: [{ key: 'five_hour', label: '5-hour', used_pct: 100, resets_at: now + 600_000, blocked: true }],
  })
  assert.equal(limitedNow(blocked, now), true)
  assert.equal(limitedNow(undefined, now), false)
})

test('every reset says how long and at what time', () => {
  assert.equal(formatReset(now - 500, now), 'Resetting')
  assert.match(formatReset(now + 30_000, now), /^Resets in under a minute · \S/)
  assert.match(formatReset(now + 24 * 60_000, now), /^Resets in 24m · \S/)
  assert.match(formatReset(now + 2 * 3600_000 + 15 * 60_000, now), /^Resets in 2h 15m · \S/)
  assert.match(formatReset(now + 3 * 86_400_000 + 6 * 3600_000, now), /^Resets in 3d 6h · \S/)
})

test('the pace says where a window is heading in plain words', () => {
  const under = windowPace(
    { key: 'five_hour', label: '5-hour', used_pct: 12, resets_at: now + Math.round(1.7 * 3600_000), blocked: false },
    now,
  )
  assert.equal(under?.elapsedPct, 66)
  assert.equal(under?.status, 'under')
  assert.equal(under?.text, 'On pace for 18% by the reset')

  const over = windowPace({ key: 'gemini-5h', label: 'Gemini · 5-hour', used_pct: 63, resets_at: now + 3 * 3600_000, blocked: false }, now)
  assert.equal(over?.elapsedPct, 40)
  assert.equal(over?.status, 'over')
  assert.equal(over?.text, 'On pace to reach the limit in 1h 10m')

  const early = windowPace({ key: 'seven_day', label: 'Weekly', used_pct: 4, resets_at: now + 6.8 * 86_400_000, blocked: false }, now)
  assert.equal(early?.text, 'On pace to reach the limit in 4d 19h')

  const limited = windowPace({ key: 'five_hour', label: '5-hour', used_pct: 100, resets_at: now + 3600_000, blocked: true }, now)
  assert.equal(limited?.text, undefined)
})

test('the pace shows early with usage, with elapsed time, or never in the first five minutes', () => {
  const resets = Date.UTC(2027, 0, 17)
  const monthly = windowPace(
    { key: 'monthly', label: 'Go · Monthly', used_pct: 34, resets_at: resets, blocked: false },
    resets - (29 * 24 + 13) * 3600_000,
  )
  assert.equal(monthly?.elapsedPct, 5)
  assert.equal(monthly?.text, 'On pace to reach the limit in 2d 19h')

  const byTime = windowPace({ key: 'five_hour', label: '5-hour', used_pct: 0.5, resets_at: now + 4.5 * 3600_000, blocked: false }, now)
  assert.equal(byTime?.elapsedPct, 10)
  assert.equal(byTime?.text, 'On pace for 5% by the reset')

  const tooSoon = windowPace(
    { key: 'five_hour', label: '5-hour', used_pct: 5, resets_at: now + 5 * 3600_000 - 2 * 60_000, blocked: false },
    now,
  )
  assert.equal(tooSoon?.text, undefined)

  const soonEnough = windowPace(
    { key: 'five_hour', label: '5-hour', used_pct: 5, resets_at: now + 5 * 3600_000 - 5 * 60_000, blocked: false },
    now,
  )
  assert.equal(soonEnough?.text, 'On pace to reach the limit in 1h 35m')
})

test('a monthly window paces against the month before its reset', () => {
  const resets = Date.UTC(2027, 0, 17, 22, 9)
  const mid = windowPace(
    { key: 'monthly', label: 'Go · Monthly', used_pct: 40, resets_at: resets, blocked: false },
    resets - 10 * 86_400_000,
  )
  assert.equal(mid?.elapsedPct, 68)
  assert.equal(mid?.text, 'On pace for 59% by the reset')

  const fresh = windowPace(
    { key: 'monthly', label: 'Go · Monthly', used_pct: 15, resets_at: resets, blocked: false },
    resets - (30 * 24 + 13) * 3600_000,
  )
  assert.equal(fresh?.elapsedPct, 1)
  assert.equal(fresh?.status, 'over')

  const monthEnd = Date.UTC(2027, 2, 31)
  const march = windowPace(
    { key: 'monthly', label: 'Go · Monthly', used_pct: 50, resets_at: monthEnd, blocked: false },
    monthEnd - 15.5 * 86_400_000,
  )
  assert.equal(march?.elapsedPct, 50, 'the month before March 31 starts on February 28')
})

test('formatUpdatedAgo handles never checked and recent timestamps', () => {
  assert.equal(formatUpdatedAgo(0, now), 'Not checked yet')
  assert.equal(formatUpdatedAgo(now - 10_000, now), 'Updated just now')
  assert.equal(formatUpdatedAgo(now - 45_000, now), 'Updated 45s ago')
})
