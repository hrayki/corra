import { test } from 'node:test'
import assert from 'node:assert/strict'
import { nestUnder, nestedMark, nestedTally, startedBy } from '../src/lib/nested.ts'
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
    nested: false,
    created_at: Number(id.replace(/\D/g, '')) || 0,
    updated_at: 0,
    ...extra,
  }) as Thread

const under = (id: string, parent: string) => thread(id, { started_by: parent, nested: true })

test('nested threads go under a listed parent and stay top level when it is not listed', () => {
  const lead = thread('lead1')
  const plain = thread('plain2', { started_by: 'lead1' })
  const { children, nested } = nestUnder([lead, under('w4', 'lead1'), under('w3', 'lead1'), plain, under('w5', 'gone')])
  assert.deepEqual(
    children.get('lead1')?.map((t) => t.id),
    ['w3', 'w4'],
  )
  assert.deepEqual([...nested].sort(), ['w3', 'w4'])
  assert.equal(children.has('gone'), false)
})

test('a thread nests only while its parent and itself are both open or both settled', () => {
  const openParent = thread('p1')
  const settledParent = thread('p2', { settled_at: 9 })
  const openUnderOpen = thread('c3', { started_by: 'p1', nested: true })
  const settledUnderOpen = thread('c4', { started_by: 'p1', nested: true, settled_at: 4 })
  const openUnderSettled = thread('c5', { started_by: 'p2', nested: true })
  const settledUnderSettled = thread('c6', { started_by: 'p2', nested: true, settled_at: 6 })
  const { children, nested } = nestUnder([
    openParent,
    settledParent,
    openUnderOpen,
    settledUnderOpen,
    openUnderSettled,
    settledUnderSettled,
  ])
  assert.deepEqual(
    children.get('p1')?.map((t) => t.id),
    ['c3'],
  )
  assert.deepEqual(
    children.get('p2')?.map((t) => t.id),
    ['c6'],
  )
  assert.deepEqual([...nested].sort(), ['c3', 'c6'])
})

test('a settled child of an open parent is top level, and an open child of a settled parent is top level', () => {
  const list = [
    thread('p1'),
    thread('p2', { settled_at: 9 }),
    thread('c3', { started_by: 'p1', nested: true, settled_at: 4 }),
    thread('c4', { started_by: 'p2', nested: true }),
  ]
  const { children, nested } = nestUnder(list)
  assert.equal(children.size, 0)
  assert.equal(nested.size, 0)
})

test('the panel lists every thread a thread started, nested or not, but not trashed ones', () => {
  const list = [under('w2', 'l'), thread('p1', { started_by: 'l' }), thread('t3', { started_by: 'l', hidden_at: 1 }), thread('x4')]
  assert.deepEqual(
    startedBy(list, 'l').map((t) => t.id),
    ['p1', 'w2'],
  )
})

test('the badge shows the thread that most needs attention, then whether any still work', () => {
  assert.equal(nestedMark(['running', 'error', 'idle']), 'error')
  assert.equal(nestedMark(['running', 'waiting']), 'waiting')
  assert.equal(nestedMark(['running', 'idle']), 'running')
  assert.equal(nestedMark(['idle', 'idle']), 'idle')
  assert.deepEqual(nestedTally(['running', 'starting', 'error', 'idle']), ['2 working', '1 failed', '1 finished'])
})
