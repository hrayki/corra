import { test } from 'node:test'
import assert from 'node:assert/strict'
import { nestUnder, nestedMark } from '../src/lib/nested.ts'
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

test('a folded group of threads shows that one of them waits for you', () => {
  assert.equal(nestedMark(['running', 'waiting', 'error']), 'waiting')
  assert.equal(nestedMark(['running', 'error', 'idle']), 'error')
})
