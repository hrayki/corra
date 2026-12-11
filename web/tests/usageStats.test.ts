import { test } from 'node:test'
import assert from 'node:assert/strict'
import { costNote, modelName, money } from '../src/lib/usageStats.ts'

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

test('modelName names the models each harness reports', () => {
  const cases: [string, string][] = [
    ['claude-opus-5-5', 'Opus 5.5'],
    ['claude-haiku-4-5-20251001', 'Haiku 4.5'],
    ['gemini-4-neon', 'Gemini 4 Neon'],
    ['gemini-3.1-pro', 'Gemini 3.1 Pro'],
    ['gpt-oss-120b-medium', 'gpt-oss-120b-medium'],
    ['unknown', 'Unknown model'],
  ]
  for (const [id, name] of cases) assert.equal(modelName(id), name)
})

test('costNote says how much of the cost is an estimate', () => {
  const base = {
    input_tokens: 0,
    output_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    reasoning_tokens: 0,
    cache_hit: 0,
    turns: 1,
    duration_ms: 0,
    compactions: 0,
  }
  assert.equal(costNote({ ...base, cost_usd: 2, estimated_usd: 0, unpriced_tokens: 0 }), 'Reported by the harnesses.')
  assert.equal(costNote({ ...base, cost_usd: 2, estimated_usd: 2, unpriced_tokens: 0 }), 'Estimated from list prices.')
  assert.equal(costNote({ ...base, cost_usd: 5.37, estimated_usd: 0.39, unpriced_tokens: 0 }), 'Includes $0.39 estimated from list prices.')
  assert.equal(
    costNote({ ...base, cost_usd: 1, estimated_usd: 0, unpriced_tokens: 12000 }),
    "Reported by the harnesses. 12,000 tokens from models with no known price aren't counted.",
  )
})
