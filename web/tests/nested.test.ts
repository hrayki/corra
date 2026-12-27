import { test } from 'node:test'
import assert from 'node:assert/strict'
import { familySettled, groupLine, groupsWith, hasOwnRow, nestUnder, unfold, type Ask } from '../src/lib/nested.ts'
import { working, type Live } from '../src/lib/status.ts'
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

const under = (id: string, parent: string, extra: Partial<Thread> = {}) => thread(id, { started_by: parent, nested: true, ...extra })
const inTurn = (turn: string, status: Thread['status'], ...ids: string[]) =>
  ids.map((id) => under(id, 'lead', { started_in: turn, status }))
const live = (t: Thread): Live => t.status
const ids = (list: Thread[] = []) => list.map((t) => t.id)
const asking = (extra: Partial<Ask> = {}): Ask => ({ live, unread: (t) => t.last_reply_seq > 0, mine: () => false, ...extra })

test('nested threads go under a listed parent in the order they started, and stay top level when it is not listed', () => {
  const lead = thread('lead1')
  const plain = thread('plain2', { started_by: 'lead1' })
  const { children, nested } = nestUnder([lead, under('w4', 'lead1'), under('w3', 'lead1'), plain, under('w5', 'gone')])
  assert.deepEqual(ids(children.get('lead1')), ['w3', 'w4'])
  assert.deepEqual([...nested].sort(), ['w3', 'w4'])
})

test('a thread nested under a nested one shows under the top thread, and a loop hides nobody', () => {
  const { children, nested } = nestUnder([thread('lead1'), under('w2', 'lead1'), under('w3', 'w2')])
  assert.deepEqual(ids(children.get('lead1')), ['w2', 'w3'])
  assert.equal(nested.has('w3'), true)
  assert.equal(nestUnder([under('a1', 'b2'), under('b2', 'a1')]).nested.size, 0)
})

test('the count is of the groups that are still going, never of everything a thread ever started', () => {
  const old = inTurn('t1', 'idle', 'a1', 'a2', 'a3')
  const first = [...inTurn('t2', 'idle', 'b1', 'b2', 'b3'), ...inTurn('t2', 'running', 'b4', 'b5', 'b6')]
  const second = inTurn('t3', 'running', 'c1')
  const running = (all: Thread[]) => groupsWith(working, all, live)
  const line = (all: Thread[]) => groupLine(running(all), live)
  assert.equal(line([...old, ...first]), '3 of 6 threads working')
  assert.equal(line([...old, ...first, ...second]), '4 of 7 threads working')
  assert.equal(line([...old, ...second]), '1 thread working')
  const left = [...inTurn('t4', 'idle', 'e1', 'e2'), ...inTurn('t4', 'waiting', 'e3'), ...inTurn('t5', 'error', 'f1')]
  assert.deepEqual(running([...old, ...left]), [])
  assert.equal(line([...left, ...second]), '1 thread working')
  assert.equal(groupLine(left.slice(0, 3), live), '2 of 3 threads finished')
  const unknown = ['d1', 'd2', 'd3'].map((id) => under(id, 'lead'))
  assert.equal(line([...unknown, under('d4', 'lead', { status: 'running' })]), '1 thread working')
})

test('an unfolded group keeps its rows as its threads finish, and drops a finished group once a new one starts', () => {
  const group = inTurn('t1', 'running', 'a1', 'a2')
  const opened = unfold(group, live)
  assert.deepEqual(opened.rows, ['a1', 'a2'])
  assert.equal(unfold([], live, opened), opened)
  const next = unfold(inTurn('t2', 'running', 'b1'), live, opened)
  assert.deepEqual(next, { group: ['b1'], rows: ['b1'] })
})

test('a long group shows all that are not finished, and one that starts again gets its row', () => {
  const done = inTurn('t1', 'idle', ...Array.from({ length: 12 }, (_, i) => `a${i + 1}`))
  const busy = inTurn('t1', 'running', 'b1', 'b2')
  const opened = unfold([...done, ...busy], live)
  assert.deepEqual(opened.rows, ['a1', 'a2', 'a3', 'a4', 'a5', 'a6', 'b1', 'b2'])
  const again = [...done.slice(0, 11), under('a12', 'lead', { started_in: 't1', status: 'running' }), ...busy]
  assert.deepEqual(unfold(again, live, opened).rows, [...opened.rows, 'a12'])
  assert.equal(unfold(inTurn('t1', 'running', ...Array.from({ length: 12 }, (_, i) => `c${i}`)), live).rows.length, 12)
})

test('a sub-thread has its own row when it needs you, is open, is pinned or answered you', () => {
  const rows = (t: Thread, extra?: Partial<Ask>) => hasOwnRow(t, asking(extra))
  assert.equal(rows(under('w1', 'lead', { status: 'waiting' })), true)
  assert.equal(rows(under('w1', 'lead', { status: 'error' })), true)
  assert.equal(rows(under('w1', 'lead', { status: 'running' })), false)
  assert.equal(rows(under('w1', 'lead', { last_reply_seq: 9 })), false)
  assert.equal(rows(under('w1', 'lead', { last_reply_seq: 9 }), { mine: () => true }), true)
  assert.equal(rows(under('w1', 'lead'), { open: 'w1' }), true)
  assert.equal(rows(under('w1', 'lead', { pinned_at: 1 })), true)
})

test('a settled thread stays in the list while one under it works or waits', () => {
  const lead = thread('lead', { settled_at: 1 })
  const settled = (...kids: Thread[]) => familySettled(lead, kids, asking())
  assert.equal(settled(under('w1', 'lead', { settled_at: 1 }), under('w2', 'lead')), true)
  assert.equal(settled(under('w1', 'lead', { status: 'running' })), false)
  assert.equal(settled(under('w1', 'lead', { status: 'waiting', settled_at: 1 })), false)
  assert.equal(familySettled(thread('lead'), [], asking()), false)
})
