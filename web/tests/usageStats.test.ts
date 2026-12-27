import { test } from 'node:test'
import assert from 'node:assert/strict'
import { byMachine, withDeletedTogether } from '../src/lib/usageStats.ts'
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

test('deleted projects add up into one row, and a single one keeps its own', () => {
  const group = (key: string, reported_usd: number, turns: number) => ({ key, totals: { ...base, reported_usd, turns } })
  const all = [group('a', 5, 10), group('x', 2, 3), group('y', 1, 4)]
  const { groups, deleted } = withDeletedTogether(all, (key) => key === 'a')
  assert.deepEqual(
    groups.map((g) => g.key),
    ['a'],
  )
  assert.equal(deleted?.totals.reported_usd, 3)
  assert.equal(deleted?.totals.turns, 7)
  assert.equal(all[1].totals.reported_usd, 2)
  assert.equal(withDeletedTogether(all.slice(0, 2), (key) => key === 'a').deleted, undefined)
})

test('a machine that changed size is one row with its whole cost', () => {
  const span = (size: string, usd: number, at_most: boolean, billed = false): MachineSpend => ({
    machine: 'm1',
    name: 'box',
    provider: 'modal',
    provider_label: 'Modal',
    size,
    awake_ms: 1000,
    asleep_ms: 0,
    usd,
    at_most,
    billed,
  })
  const [box, ...rest] = byMachine([span('4x8', 2, false), span('4x32', 3, true), span('4x8', 0, false, true)])
  assert.equal(rest.length, 0)
  assert.deepEqual([box.usd, box.awake_ms, box.at_most, box.billed, box.sizes.length], [5, 3000, true, true, 2])
})
