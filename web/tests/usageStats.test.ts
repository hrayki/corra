import { test } from 'node:test'
import assert from 'node:assert/strict'
import { clusters, costNote, limitLines, money, moneyAxis, perTurn, priceText, ticks, toggled } from '../src/lib/usageStats.ts'
import type { LimitReading } from '../src/proto/LimitReading.ts'
import type { UsageTotals } from '../src/proto/UsageTotals.ts'

const base: UsageTotals = {
  input_tokens: 0,
  output_tokens: 0,
  cache_read_tokens: 0,
  cache_write_tokens: 0,
  reasoning_tokens: 0,
  reported_usd: 0,
  estimated_usd: 0,
  calls_usd: 0,
  unpriced_tokens: 0,
  turns: 1,
  timed_turns: 1,
  duration_ms: 0,
  compactions: 0,
}

test('money keeps cents under $100, hides them above, and never shows a tiny cost as zero', () => {
  const cases: [number, string][] = [
    [0, '$0'],
    [0.0012, '<$0.01'],
    [0.5, '$0.50'],
    [12.345, '$12.35'],
    [99.994, '$99.99'],
    [1234.56, '$1,235'],
  ]
  for (const [usd, shown] of cases) assert.equal(money(usd), shown)
})

test('a cost says how much of it is reported, estimated, or has no price, and unpriced tokens never show as free', () => {
  assert.equal(costNote({ ...base, reported_usd: 2 }), 'Reported by the agents.')
  assert.equal(costNote({ ...base, estimated_usd: 2 }), 'Estimated from list prices.')
  assert.equal(
    costNote({ ...base, reported_usd: 4.98, estimated_usd: 0.39 }),
    '$4.98 reported by the agents, $0.39 estimated from list prices.',
  )
  assert.equal(
    costNote({ ...base, reported_usd: 1, unpriced_tokens: 12000 }),
    "Reported by the agents. 12k tokens from models with no known price aren't in this total.",
  )
  assert.equal(priceText({ ...base, unpriced_tokens: 12000 }), 'No price')
  assert.equal(priceText({ ...base, estimated_usd: 1.5 }), '$1.50 est.')
  assert.equal(priceText({ ...base, reported_usd: 1, estimated_usd: 0.5 }), '$1.50')
  assert.equal(priceText(base), '$0')
})

test('the average cost of a turn leaves out title calls, which have no turn of their own', () => {
  const t = { ...base, reported_usd: 2.1, calls_usd: 0.1, turns: 4, timed_turns: 4, duration_ms: 400_000 }
  assert.deepEqual(perTurn(t), { ms: 100_000, usd: 0.5 })
  assert.equal(perTurn({ ...base, reported_usd: 0.1, calls_usd: 0.1, turns: 0, timed_turns: 0 }).usd, undefined)
})

test('clicking a filter value picks it, and clicking it again drops only that part', () => {
  const one = toggled({}, 'agent', 'claude')
  assert.deepEqual(one, { agent: 'claude' })
  const two = toggled(one, 'project', 'p1')
  assert.deepEqual(two, { agent: 'claude', project: 'p1' })
  assert.deepEqual(toggled(two, 'agent', 'codex'), { agent: 'codex', project: 'p1' })
  assert.deepEqual(toggled(two, 'agent', 'claude'), { project: 'p1' })
})

test('axis ticks are round numbers that reach past the largest value', () => {
  assert.deepEqual(ticks(0), [0, 1])
  assert.deepEqual(ticks(7.3), [0, 2.5, 5, 7.5])
  assert.deepEqual(ticks(12_400_000), [0, 5_000_000, 10_000_000, 15_000_000])
  assert.deepEqual(ticks(0.042), [0, 0.02, 0.04, 0.06])
})

test('a money axis keeps one style for all its ticks', () => {
  const halves = [0, 0.5, 1, 1.5]
  assert.deepEqual(halves.map(moneyAxis(halves)), ['$0.00', '$0.50', '$1.00', '$1.50'])
  const whole = [0, 500, 1000, 1500]
  assert.deepEqual(whole.map(moneyAxis(whole)), ['$0', '$500', '$1,000', '$1,500'])
})

const reading = (r: Partial<LimitReading> & { at: number }): LimitReading => ({
  agent: 'claude',
  window: 'five_hour',
  label: '5-hour',
  blocked: false,
  cause: 'reading',
  ...r,
})

test('a limit line drops to zero at its reset, starts at the range, and pairs a resume with its hit', () => {
  const h = 3_600_000
  const lines = limitLines(
    [
      reading({ at: -2 * h, used_pct: 40, resets_at: 2 * h }),
      reading({ at: 1 * h, used_pct: 70, resets_at: 2 * h }),
      reading({ at: 3 * h, used_pct: 10, resets_at: 8 * h }),
      reading({ at: 4 * h, used_pct: 100, blocked: true, cause: 'hit', thread: 't1', resets_at: 8 * h }),
      reading({ at: 8 * h, window: '', label: '', cause: 'resume', thread: 't1' }),
      reading({ at: 2 * h, window: 'seven_day', label: 'Weekly', used_pct: 20 }),
      reading({ at: 5 * h, window: 'seven_day', label: 'Weekly' }),
      reading({ at: -1 * h, window: 'seven_day_opus', label: 'Weekly (Opus)', used_pct: 100, blocked: true, cause: 'hit', thread: 't2' }),
      reading({ at: 3 * h, window: '', label: '', cause: 'resume', thread: 't2' }),
      reading({ at: 3 * h, window: 'seven_day_opus', label: 'Weekly (Opus)', used_pct: 5 }),
    ],
    0,
    10 * h,
  )
  const opus = lines.find((l) => l.window === 'seven_day_opus')!
  assert.deepEqual(opus.hits, [], 'a hit before the range is not drawn')
  assert.deepEqual(
    opus.resumes.map((e) => e.thread),
    ['t2'],
    'a resume finds its hit even when the hit came before the range',
  )
  const five = lines.find((l) => l.window === 'five_hour')!
  assert.deepEqual(
    five.points.map((p) => [p.at / h, p.pct, p.blocked]),
    [
      [0, 40, false],
      [1, 70, false],
      [2, 0, false],
      [3, 10, false],
      [4, 100, true],
      [8, 0, false],
    ],
  )
  assert.deepEqual(
    five.hits.map((e) => [e.at / h, e.thread]),
    [[4, 't1']],
  )
  assert.deepEqual(
    five.resumes.map((e) => [e.at / h, e.thread]),
    [[8, 't1']],
  )
  const week = lines.find((l) => l.window === 'seven_day')!
  assert.deepEqual(
    week.points.map((p) => [p.at / h, p.pct]),
    [
      [2, 20],
      [5, undefined],
    ],
  )
})

test('markers closer than the gap merge into one cluster, and clusters never come closer than the gap', () => {
  const at = [40, 0, 10, 52, 20, 100, 115.9, 131.8]
  const got = clusters(at, (x) => x, 16)
  assert.deepEqual(
    got.map((c) => [c.x0, c.x1, c.items.length]),
    [
      [0, 20, 3],
      [40, 52, 2],
      [100, 131.8, 3],
    ],
  )
  for (let i = 1; i < got.length; i++) assert.ok(got[i].x0 - got[i - 1].x1 >= 16)
  assert.deepEqual(
    clusters([], (x: number) => x, 16),
    [],
  )
})
