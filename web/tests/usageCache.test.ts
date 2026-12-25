import { test } from 'node:test'
import assert from 'node:assert/strict'
import { cachedUsageReport, storeUsageReport } from '../src/lib/usageCache.ts'
import type { UsageReport } from '../src/proto/UsageReport.ts'
import type { UsageTotals } from '../src/proto/UsageTotals.ts'

const totals = (turns: number): UsageTotals => ({
  input_tokens: turns * 100,
  output_tokens: 0,
  cache_read_tokens: 0,
  cache_write_tokens: 0,
  reasoning_tokens: 0,
  reported_usd: turns,
  estimated_usd: 0,
  calls_usd: 0,
  unpriced_tokens: 0,
  turns,
  timed_turns: turns,
  duration_ms: 0,
  compactions: 0,
})

const report = (turns: number): UsageReport => ({
  range: '7d',
  filter: {},
  until: 1000,
  step: 'day',
  buckets: [],
  totals: totals(turns),
  agents: [],
  models: [],
  projects: [],
  threads: [],
  more_threads: 0,
})

test('a report for one range, filter, thread or zone is not served for another', () => {
  storeUsageReport('30d', { agent: 'codex' }, 'thread-2', 'Europe/Berlin', report(9))
  assert.equal(cachedUsageReport('30d', { agent: 'codex' }, 'thread-2', 'Europe/Berlin')?.totals.turns, 9)
  assert.equal(cachedUsageReport('7d', { agent: 'codex' }, 'thread-2', 'Europe/Berlin'), undefined)
  assert.equal(cachedUsageReport('30d', {}, 'thread-2', 'Europe/Berlin'), undefined)
  assert.equal(cachedUsageReport('30d', { agent: 'codex' }, 'thread-3', 'Europe/Berlin'), undefined)
  assert.equal(cachedUsageReport('30d', { agent: 'codex' }, 'thread-2', 'UTC'), undefined)
})
