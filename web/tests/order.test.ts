import { test } from 'node:test'
import assert from 'node:assert/strict'
import { lastSentBy, newestSentFirst } from '../src/lib/order.ts'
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

test("a project's threads list the one I last sent to first, then by when they started", () => {
  const threads = [
    thread('started-first', 'api', 100),
    thread('started-last', 'api', 900),
    thread('wrote-recently', 'api', 50),
    thread('wrote-long-ago', 'api', 400),
    thread('tie-b', 'api', 300),
    thread('tie-a', 'api', 300),
  ]
  const sent = { 'wrote-recently': 1000, 'wrote-long-ago': 200 }
  assert.deepEqual(
    threads.sort(newestSentFirst(sent)).map((t) => t.id),
    ['wrote-recently', 'started-last', 'tie-a', 'tie-b', 'wrote-long-ago', 'started-first'],
  )
})
