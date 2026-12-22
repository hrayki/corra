import { test } from 'node:test'
import assert from 'node:assert/strict'
import { saidIn, withEarlier } from '../src/lib/said.ts'
import { buildView } from '../src/lib/timeline.ts'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'

const text = (text: string) => [{ type: 'text' as const, text }]
const started = (seq: number, turn: string, words: string): StoredEvent => ({
  seq,
  ts: seq * 10,
  kind: 'turn_started',
  turn,
  input: text(words),
  settings: {},
})
const midway = (seq: number, turn: string, id: string, words: string, parent?: string): StoredEvent => ({
  seq,
  ts: seq * 10,
  kind: 'item_completed',
  turn,
  item: { id, parent, type: 'user_message', content: text(words) },
})

test('the list has what I sent, also while the agent worked, and nothing Corra or an agent sent', () => {
  const view = buildView(
    [
      started(1, 'a', 'First\n\nthing'),
      midway(2, 'a', 'a:input', 'First\n\nthing'),
      midway(3, 'a', 'm1', 'also this'),
      midway(4, 'a', 'm2', 'told to a subagent', 'agent-1'),
      started(5, 'b', '[corra] Reminder: look'),
      started(6, 'c', '/compact'),
      started(7, 'd', 'Last'),
    ],
    false,
  )
  assert.deepEqual(
    view.turns.flatMap(saidIn).map((m) => [m.item, m.text]),
    [
      ['a:input', 'First thing'],
      ['m1', 'also this'],
      ['d:input', 'Last'],
    ],
  )
})

test('messages from before what is loaded come first, once, and rewound ones stay away', () => {
  const all = [
    { seq: 1, item: 'old', text: 'old', at: 10 },
    { seq: 5, item: 'here', text: 'here', at: 50 },
    { seq: 9, item: 'rewound', text: 'rewound', at: 90 },
  ]
  const loaded = [
    { item: 'here', text: 'here', at: 50 },
    { item: 'new', text: 'new', at: 120 },
  ]
  assert.deepEqual(
    withEarlier(all, loaded).map((m) => m.item),
    ['old', 'here', 'new'],
  )
})
