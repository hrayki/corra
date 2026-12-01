import { test } from 'node:test'
import assert from 'node:assert/strict'
import { lastSentBy } from '../src/lib/order.ts'
import type { Thread } from '../src/proto/Thread.ts'

const thread = (id: string, project: string, created_at: number, hidden = false) =>
  ({ id, project, created_at, hidden_at: hidden ? 1 : undefined }) as unknown as Thread

test('a project ranks by the last message I sent in any of its threads', () => {
  const threads = [
    thread('a1', 'api', 100),
    thread('a2', 'api', 500),
    thread('w1', 'web', 300),
    thread('w2', 'web', 50),
    thread('d1', 'docs', 900, true),
  ]
  const last = lastSentBy(threads, { w2: 800, a1: 600 }, (t) => t.project)
  assert.deepEqual(Object.fromEntries(last), { api: 600, web: 800 })
})
