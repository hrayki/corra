import { test } from 'node:test'
import assert from 'node:assert/strict'
import { apply, applyDelta, buildView, emptyView, openRequest, parts, patchItemDetail, type Entry } from '../src/lib/timeline.ts'
import { accessState, cardsOutOfView } from '../src/lib/access.ts'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'

let seq = 0
const ev = (ts: number, e: object) => ({ seq: ++seq, ts, ...e }) as unknown as StoredEvent
const tool = (turn: string, id: string, ts: number) =>
  ev(ts, { kind: 'item_completed', turn, item: { id, type: 'tool_call', name: 'Bash', input: {}, status: 'completed' } })
const said = (turn: string, id: string, ts: number, text: string) =>
  ev(ts, { kind: 'item_completed', turn, item: { id, type: 'user_message', content: [{ type: 'text', text }] } })
const answer = (turn: string, id: string, ts: number, text: string) =>
  ev(ts, { kind: 'item_completed', turn, item: { id, type: 'agent_message', text } })

const ids = (es: Entry[]) => es.map((e) => (e.type === 'item' ? e.item.id : e.type))

const shape = (es: Entry[], done = true) => parts(es, done).map((p) => (p.type === 'work' ? ids(p.entries) : ids([p.entry])[0]))

function turnOf(events: StoredEvent[]) {
  const v = emptyView()
  for (const e of events) apply(v, e)
  return v.turns[0]
}

test('a message that gets more text after a step moves to its latest place and stays one item', () => {
  const v = emptyView()
  apply(v, ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} }))
  applyDelta(v, 't1', 'm', undefined, { type: 'text', text: 'Let me ' })
  apply(v, tool('t1', 'a', 2000))
  applyDelta(v, 't1', 'm', undefined, { type: 'text', text: 'check.' })
  const live = v.turns[0].entries[0]
  assert.ok(live.type === 'item' && live.item.id === 'a')
  const before = turnOf([
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} }),
    tool('t1', 'a', 2000),
    answer('t1', 'm', 3000, 'Let me check.'),
    ev(3000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
  ])
  assert.deepEqual(ids(before.entries), ['a', 'm'])
  assert.deepEqual(shape(v.turns[0].entries, false), [['a'], 'm'])
  apply(v, answer('t1', 'm', 3000, 'Let me check.'))
  apply(v, ev(3000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }))
  assert.deepEqual(ids(v.turns[0].entries), ['a', 'm'])
  const m = v.turns[0].entries[1]
  assert.ok(m.type === 'item' && m.item.done && m.item.body.type === 'agent_message' && m.item.body.text === 'Let me check.')
})

test('a message stored before a step that goes on after it keeps its first words while the rest comes in', () => {
  const v = emptyView()
  apply(v, ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} }))
  apply(v, answer('t1', 'm', 1500, 'Let me '))
  apply(v, tool('t1', 'a', 2000))
  apply(v, ev(2500, { kind: 'item_started', turn: 't1', item: { id: 'm', type: 'agent_message', text: 'Let me ' } }))
  applyDelta(v, 't1', 'm', undefined, { type: 'text', text: 'check' })
  applyDelta(v, 't1', 'm', undefined, { type: 'text', text: ' it.' })
  const m = v.turns[0].entries.at(-1)!
  assert.ok(m.type === 'item' && m.item.id === 'm' && m.item.live === 'Let me check it.')
  apply(v, answer('t1', 'm', 3000, 'Let me check it.'))
  assert.deepEqual(ids(v.turns[0].entries), ['a', 'm'])
})

test('whatever the agent wrote stays out of the folds, while it works and after', () => {
  const t = turnOf([
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'why is it slow?' }], settings: {} }),
    answer('t1', 'first', 1500, 'Let me look.'),
    tool('t1', 'a', 2000),
    tool('t1', 'b', 2500),
    answer('t1', 'finding', 3000, 'The query has no index.'),
    tool('t1', 'c', 4000),
    said('t1', 't2:input', 5000, 'is it safe to add one?'),
    answer('t1', 'reply', 6000, 'Yes, the table is small.'),
    tool('t1', 'd', 7000),
    ev(8000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
  ])
  const expected = ['first', ['a', 'b'], 'finding', ['c'], 't2:input', 'reply', ['d']]
  assert.deepEqual(shape(t.entries, false), expected)
  assert.deepEqual(shape(t.entries, true), expected)
})

test('a key you gave stays where the agent asked for it, while it works and after', () => {
  const events = [
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'deploy it' }], settings: {} }),
    tool('t1', 'a', 2000),
    ev(3000, { kind: 'request', turn: 't1', id: 'r1', request: { type: 'hub_action', action: 'secret.request', input: { name: 'KEY' } } }),
    ev(4000, { kind: 'request_resolved', id: 'r1', response: { type: 'allow', always: false } }),
    tool('t1', 'b', 5000),
    answer('t1', 'reply', 6000, 'Deployed.'),
  ]
  const expected = [['a'], 'request', ['b'], 'reply']
  assert.deepEqual(shape(turnOf(events).entries, false), expected)
  assert.deepEqual(shape(turnOf([...events, ev(7000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' })]).entries), expected)
})

test('a thread opened on its last turns ignores steps of earlier turns until those load', () => {
  const start = (turn: string, ts: number) => ev(ts, { kind: 'turn_started', turn, input: [{ type: 'text', text: turn }], settings: {} })
  const done = (turn: string, ts: number) => ev(ts, { kind: 'turn_completed', turn, outcome: 'completed' })
  const older = [start('t1', 1), tool('t1', 'agent', 2), done('t1', 3)]
  const window = [start('t2', 4), answer('t2', 'a2', 5, 'two'), done('t2', 6), answer('t1', 'late', 7, 'the agent of turn 1 finished')]
  const partial = buildView(window, true)
  assert.deepEqual(
    partial.turns.map((t) => t.id),
    ['t2'],
    'a step of an unloaded turn showed up as a turn of its own',
  )
  const whole = buildView([...older, ...window], false)
  assert.deepEqual(
    whole.turns.map((t) => [t.id, ids(t.entries)]),
    [
      ['t1', ['agent', 'late']],
      ['t2', ['a2']],
    ],
  )
})

test('a notice sent between turns shows after the turn before it, opened whole or from its end', () => {
  const start = (turn: string, ts: number) => ev(ts, { kind: 'turn_started', turn, input: [{ type: 'text', text: turn }], settings: {} })
  const done = (turn: string, ts: number) => ev(ts, { kind: 'turn_completed', turn, outcome: 'completed' })
  const note = (ts: number, text: string) => ev(ts, { kind: 'notice', level: 'warning', text })
  const older = [
    note(1, 'Before any turn'),
    start('t1', 2),
    answer('t1', 'a1', 3, 'one'),
    done('t1', 4),
    note(5, 'The machine running this thread stopped.'),
  ]
  const window = [start('t2', 6), answer('t2', 'a2', 7, 'two'), done('t2', 8), note(9, "Couldn't send: the machine is asleep")]
  const text = (e: Entry) => (e.type === 'notice' ? e.text : e.type)
  const where = (v: ReturnType<typeof buildView>) => ({
    top: v.preface.map(text),
    turns: v.turns.map((t) => [t.id, t.after.map(text)]),
  })
  const partial = buildView(window, true)
  assert.deepEqual(where(partial), { top: [], turns: [['t2', ["Couldn't send: the machine is asleep"]]] })
  apply(partial, note(10, 'The machine restarted.'))
  assert.deepEqual(partial.turns[0].after.map(text), ["Couldn't send: the machine is asleep", 'The machine restarted.'])
  assert.deepEqual(where(buildView([...older, ...window], false)), {
    top: ['Before any turn'],
    turns: [
      ['t1', ['The machine running this thread stopped.']],
      ['t2', ["Couldn't send: the machine is asleep"]],
    ],
  })
})

test('a thread cached before session events carried models still opens', () => {
  const v = buildView(
    [
      ev(1000, { kind: 'session', session_id: 's', cwd: '~', model: 'opus', tools: [], slash_commands: [] }),
      ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'hi' }], settings: {} }),
      answer('t1', 'm', 2000, 'hello'),
      ev(2000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
    ],
    false,
  )
  assert.equal(v.model, 'opus')
  assert.deepEqual(ids(v.turns[0].entries), ['m'])
})

test('a message the agent never read is marked on its own bubble, whether it was sent mid-turn or began the turn', () => {
  const v = emptyView()
  for (const e of [
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} }),
    said('t1', 't1:input', 1000, 'go'),
    tool('t1', 'a', 2000),
    said('t1', 't2:input', 3000, 'and this'),
    ev(4000, { kind: 'unread', item: 't2:input' }),
    ev(4000, { kind: 'turn_completed', turn: 't1', outcome: 'interrupted' }),
    ev(5000, { kind: 'turn_started', turn: 't3', input: [{ type: 'text', text: 'again' }], settings: {} }),
    said('t3', 't3:input', 5000, 'again'),
    ev(5100, { kind: 'unread', item: 't3:input' }),
    ev(5100, { kind: 'turn_completed', turn: 't3', outcome: 'interrupted' }),
  ])
    apply(v, e)
  const [t1, t3] = v.turns
  const mid = t1.entries.find((e) => e.type === 'item' && e.item.id === 't2:input')
  assert.ok(mid && mid.type === 'item' && mid.item.unread)
  assert.ok(!t1.unread)
  assert.ok(t3.unread)
})

test('deferred tool calls keep their completed seq and patch full detail cleanly', () => {
  const start = ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'read' }], settings: {} })
  const toolStart = ev(1100, {
    kind: 'item_started',
    turn: 't1',
    item: { id: 'tool-1', type: 'tool_call', name: 'Read', input: { file_path: 'a.rs' }, status: 'running' },
  })
  const toolDone = ev(1200, {
    kind: 'item_completed',
    turn: 't1',
    item: {
      id: 'tool-1',
      type: 'tool_call',
      name: 'Read',
      input: { file_path: 'a.rs' },
      output: { text: '', is_error: false, images: [], deferred: true },
      status: 'completed',
    },
  })
  const v = buildView([start, toolStart, toolDone], false)
  const entry = v.turns[0].entries[0]
  assert.equal(entry.type, 'item')
  assert.equal(entry.item.seq, toolDone.seq)
  assert.equal(entry.item.body.type, 'tool_call')
  assert.equal(entry.item.body.output?.deferred, true)

  const ok = patchItemDetail(v, 'tool-1', {
    type: 'tool_call',
    name: 'Read',
    input: { file_path: 'a.rs' },
    output: { text: 'full file body', is_error: false, images: [] },
    status: 'completed',
  })
  assert.equal(ok, true)
  const updated = v.turns[0].entries[0]
  assert.equal(updated.type, 'item')
  assert.equal(updated.item.body.type, 'tool_call')
  assert.equal(updated.item.body.output?.text, 'full file body')
  assert.equal(updated.item.body.output?.deferred, undefined)
})

test('tool calls the hub sent without their input keep their order, start and end', () => {
  const stub = (id: string, ts: number, parent?: string) =>
    ev(ts, { kind: 'item_started', turn: 't1', item: { id, parent, type: 'tool_call', name: 'Read', input: null, status: 'running' } })
  const ended = (id: string, ts: number, parent?: string) =>
    ev(ts, { kind: 'item_completed', turn: 't1', item: { id, parent, type: 'tool_call', name: 'Read', input: {}, status: 'completed' } })
  const t = turnOf([
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'run' }], settings: {} }),
    stub('a', 2000),
    stub('b', 3000),
    ended('b', 4000),
    stub('child', 5000, 'a'),
    ended('child', 6000, 'a'),
    ended('a', 9000),
    ev(9000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
  ])
  assert.deepEqual(
    t.entries.map((e) => e.type === 'item' && [e.item.id, e.item.parent, e.item.at, e.item.ended]),
    [
      ['a', undefined, 2000, 9000],
      ['b', undefined, 3000, 4000],
      ['child', 'a', 5000, 6000],
    ],
  )
})

test('a request that comes after its turn ended shows after the turn and leaves the reply out of the work', () => {
  const v = emptyView()
  for (const e of [
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'review it' }], settings: {} }),
    tool('t1', 'spawn', 2000),
    answer('t1', 'm', 3000, 'A subagent is on it.'),
    ev(3000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
    ev(5000, { kind: 'request', id: 'r1', turn: 't1', request: { type: 'tool_approval', tool: 'Bash', input: {}, for_session: false } }),
  ])
    apply(v, e)
  assert.equal(openRequest(v)?.id, 'r1')
  apply(v, ev(6000, { kind: 'request_resolved', id: 'r1', response: { type: 'allow', always: false } }))
  const t = v.turns[0]
  assert.deepEqual(shape(t.entries), [['spawn'], 'm'])
  assert.deepEqual(
    t.after.map((e) => (e.type === 'request' ? [e.request.id, e.request.response?.type] : e.type)),
    [['r1', 'allow']],
  )
  assert.equal(openRequest(v), undefined)
})

test('an access card stays findable after its turn, out of the work, until the hub says it ended', () => {
  const ask = { project: 'site', things: [], why: 'deploy', hours: 2, always: false }
  const v = emptyView()
  for (const e of [
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'ship it' }], settings: {} }),
    ev(2000, { kind: 'request', id: 'hub-1', turn: 't1', request: { type: 'hub_action', action: 'access.request', input: ask } }),
    tool('t1', 'build', 3000),
    ev(4000, { kind: 'turn_completed', turn: 't1', outcome: 'completed' }),
  ])
    apply(v, e)
  assert.equal(openRequest(v)?.id, 'hub-1')
  const card = () => {
    const e = v.turns[0].entries.find((e) => e.type === 'request')
    assert.ok(e?.type === 'request')
    return e.request
  }
  apply(v, ev(10_000, { kind: 'request_resolved', id: 'hub-1', response: { type: 'allow', always: false } }))
  assert.equal(openRequest(v), undefined)
  assert.deepEqual(shape(v.turns[0].entries), ['request', ['build']])
  assert.deepEqual(accessState(card(), ask), { is: 'allowed', until: 10_000 + 7_200_000 })
  apply(v, ev(20_000, { kind: 'request_resolved', id: 'hub-1', response: { type: 'cancelled', why: 'user' } }))
  assert.deepEqual(accessState(card(), ask), { is: 'ended', at: 20_000, why: 'user' })
  const cards = [
    { request: 'hub-1', ask },
    { request: 'hub-0', ask, until: 9_000_000 },
  ]
  const [stray, ...none] = cardsOutOfView(v, cards)
  assert.deepEqual([stray.id, accessState(stray, ask), none], ['hub-0', { is: 'allowed', until: 9_000_000 }, []])
})

test('what the agent is stuck on comes before a card that holds nothing up', () => {
  const v = emptyView()
  const input = { project: 'site', things: [], why: 'deploy', hours: 2, always: false }
  for (const e of [
    ev(1000, { kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'ship it' }], settings: {} }),
    ev(2000, { kind: 'request', id: 'hub-1', turn: 't1', request: { type: 'hub_action', action: 'access.request', input } }),
    ev(3000, { kind: 'request', id: 'run', turn: 't1', request: { type: 'tool_approval', tool: 'Bash', input: {}, for_session: false } }),
  ])
    apply(v, e)
  assert.equal(openRequest(v)?.id, 'run')
})
