import { test } from 'node:test'
import assert from 'node:assert/strict'
import { families, nestUnder, nestedMark } from '../src/lib/nested.ts'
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
    ['w4', 'w3'],
  )
  assert.deepEqual([...nested].sort(), ['w3', 'w4'])
  assert.equal(children.has('gone'), false)
})

test('sub-threads list the open ones first, then the settled, newest on top in both', () => {
  const settled = (id: string, updated_at: number) => ({ ...under(id, 'lead1'), settled_at: 90, updated_at })
  const { children } = nestUnder([thread('lead1'), settled('w2', 70), under('w5', 'lead1'), settled('w4', 50), under('w6', 'lead1')])
  assert.deepEqual(
    children.get('lead1')?.map((t) => t.id),
    ['w6', 'w5', 'w2', 'w4'],
  )
})

test('a folded group of threads shows that one of them waits for you', () => {
  assert.equal(nestedMark(['running', 'waiting', 'error']), 'waiting')
  assert.equal(nestedMark(['running', 'error', 'idle']), 'error')
})

test('sub-threads count with the thread that started them, which is open while one of them is', () => {
  const settled = { settled_at: 1 }
  const { open, settled: done } = families([
    thread('lead1', settled),
    { ...under('w2', 'lead1'), settled_at: 1 },
    thread('lead3', settled),
    under('w4', 'lead3'),
    thread('alone5'),
  ] as Thread[])
  assert.deepEqual([open.map((t) => t.id), done.map((t) => t.id)], [['lead3', 'alone5'], ['lead1']])
})
