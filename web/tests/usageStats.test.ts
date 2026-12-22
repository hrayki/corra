import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  byMachine,
  costNote,
  foldSmall,
  money,
  moneyAxis,
  perTurn,
  priceText,
  ticks,
  toggled,
  withDeletedTogether,
} from '../src/lib/usageStats.ts'
import type { MachineSpend } from '../src/proto/MachineSpend.ts'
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
    'Reported by the agents. 12k tokens from models with no known price aren’t in this total.',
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

test('small rows fold away, but never a costly one, and never just one or two', () => {
  const fold = (all: number[], most?: number) => {
    const { shown, folded } = foldSmall(all, (n) => n, most)
    return [shown.length, folded.length]
  }
  assert.deepEqual(fold([0.4, 28, 9, 5.8, 4.5, 0.3, 0.3, 0.3, 0.2]), [5, 4])
  assert.deepEqual(fold([40, 30, 10, 8, 5, 4, 2, 0.1, 0.1, 0.1]), [7, 3])
  assert.deepEqual(fold([40, 30, 10, 8, 5, 0.1, 0.1]), [7, 0])
  assert.deepEqual(fold(Array<number>(50).fill(1), 10), [10, 40])
  assert.deepEqual(fold([]), [0, 0])
  assert.deepEqual(foldSmall([1, 3, 2], (n) => n).shown, [3, 2, 1])
})

test('deleted projects add up into one row, and a single one keeps its own', () => {
  const group = (key: string, reported_usd: number, turns: number) => ({ key, totals: { ...base, reported_usd, turns } })
  const all = [group('a', 5, 10), group('x', 2, 3), group('y', 1, 4)]
  const { groups, deleted } = withDeletedTogether(all, (key) => key === 'a')
  assert.deepEqual(
    groups.map((g) => g.key),
    ['a'],
  )
  assert.equal(deleted?.name, '2 deleted projects')
  assert.equal(deleted?.totals.reported_usd, 3)
  assert.equal(deleted?.totals.turns, 7)
  assert.equal(all[1].totals.reported_usd, 2)
  assert.equal(withDeletedTogether(all.slice(0, 2), (key) => key === 'a').deleted, undefined)
})

test('a machine that changed size is one row with its whole cost', () => {
  const span = (size: string, usd: number, at_most: boolean): MachineSpend => ({
    machine: 'm1',
    name: 'box',
    provider: 'modal',
    provider_label: 'Modal',
    size,
    awake_ms: 1000,
    asleep_ms: 0,
    usd,
    at_most,
  })
  const [box, ...rest] = byMachine([span('4x8', 2, false), span('4x32', 3, true), span('4x8', 1, false)])
  assert.equal(rest.length, 0)
  assert.deepEqual([box.usd, box.awake_ms, box.at_most, box.sizes.length], [6, 3000, true, 2])
})
