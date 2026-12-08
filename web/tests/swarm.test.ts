import { test } from 'node:test'
import assert from 'node:assert/strict'
import { nestWorkers, swarmMark, swarmTally, swarms } from '../src/lib/swarm.ts'
import type { Thread } from '../src/proto/Thread'

const thread = (id: string, extra: Partial<Thread> = {}): Thread =>
  ({
    id,
    project: 'p',
    title: id,
    agent: 'claude',
    cwd: '~',
    settings: {},
    status: 'idle',
    last_seq: 0,
    created_at: Number(id.replace(/\D/g, '')) || 0,
    updated_at: 0,
    ...extra,
  }) as Thread

const worker = (id: string, lead: string, swarm = 's1', finished = false) =>
  thread(id, { started_by: lead, worker: { swarm, role: id, workspace: 'worktree', finished } })

test('workers nest under a listed coordinator and stay top level when it is not listed', () => {
  const lead = thread('lead1')
  const started = thread('plain2', { started_by: 'lead1' })
  const { workers, nested } = nestWorkers([lead, worker('w4', 'lead1'), worker('w3', 'lead1'), started, worker('w5', 'gone')])
  assert.deepEqual(
    workers.get('lead1')?.map((t) => t.id),
    ['w3', 'w4'],
  )
  assert.deepEqual([...nested].sort(), ['w3', 'w4'])
  assert.equal(workers.has('gone'), false)
})

test('the badge shows the worker that most needs attention, then whether any still work', () => {
  assert.equal(swarmMark(['running', 'error', 'idle']), 'error')
  assert.equal(swarmMark(['running', 'waiting']), 'waiting')
  assert.equal(swarmMark(['running', 'idle']), 'running')
  assert.equal(swarmMark(['idle', 'idle']), 'idle')
  assert.equal(swarmTally(['running', 'starting', 'error', 'idle']), '2 working · 1 failed · 1 finished')
})

test('the open swarm lists before finished ones', () => {
  const list = swarms([worker('w1', 'l', 'old', true), worker('w2', 'l', 'new'), worker('w3', 'l', 'old', true)])
  assert.deepEqual(
    list.map((s) => [s.id, s.workers.length, s.finished]),
    [
      ['new', 1, false],
      ['old', 2, true],
    ],
  )
})
