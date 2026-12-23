import type { UsageReport } from '../../src/proto/UsageReport'

export * from '../../src/lib/transport'

const usage: UsageReport = {
  range: 'all',
  filter: {},
  until: 0,
  step: 'day',
  buckets: [],
  totals: {
    input_tokens: 1000,
    output_tokens: 1000,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    reasoning_tokens: 0,
    reported_usd: 13.4,
    estimated_usd: 0,
    calls_usd: 0,
    unpriced_tokens: 0,
    turns: 1,
    timed_turns: 1,
    duration_ms: 1000,
    compactions: 0,
  },
  agents: [],
  models: [],
  projects: [],
  threads: [],
  more_threads: 0,
}

export function call(c: { op: string }): Promise<unknown> {
  if (c.op === 'subscribe') return new Promise(() => {})
  if (c.op === 'usage_stats') return Promise.resolve(usage)
  if (c.op === 'changes')
    return Promise.resolve([
      {
        repo: 'app',
        base: 'main',
        branch: 'river-levels-with-flood-warnings',
        files: [{ path: 'src/map.ts', added: 12345, removed: 9876, binary: false, untracked: false }],
      },
    ])
  if (c.op === 'thread_pr')
    return Promise.resolve({
      repo: 'acme/app',
      number: 12034,
      title: 'Show river levels',
      url: 'https://example.com/pull/12034',
      draft: false,
      state: 'open',
      head: 'river-levels-with-flood-warnings',
      base: 'main',
      checks: { total: 6, failing: 0, pending: 0 },
    })
  return Promise.resolve(null)
}
