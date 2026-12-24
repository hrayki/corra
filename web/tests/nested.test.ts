import { test } from 'node:test'
import assert from 'node:assert/strict'
import { familySettled, nestUnder, nestedMark, nestedTally, startedBy } from '../src/lib/nested.ts'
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

test('a sub-thread stays with its parent, settled or not, and the family is settled only when all of it is', () => {
  const [open, done] = [thread('p1'), thread('p2', { settled_at: 9 })]
  const kid = (id: string, parent: string, settled_at?: number) => thread(id, { started_by: parent, nested: true, settled_at })
  const { children, nested } = nestUnder([open, done, kid('c3', 'p1', 4), kid('c4', 'p1'), kid('c5', 'p2', 6)])
  const under = (id: string) => children.get(id)?.map((t) => t.id)
  assert.deepEqual([under('p1'), under('p2')], [['c4', 'c3'], ['c5']])
  assert.deepEqual([...nested].sort(), ['c3', 'c4', 'c5'])
  assert.deepEqual([familySettled(open, children.get('p1')!), familySettled(done, children.get('p2')!)], [false, true])
  assert.equal(familySettled(done, [kid('c6', 'p2')]), false)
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
