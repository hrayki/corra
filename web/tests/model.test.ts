import assert from 'node:assert/strict'
import test from 'node:test'
import {
  hydrateSnapshot,
  initialState,
  isLocalThread,
  reduce,
  takeEvents,
  userMessages,
  type State,
  type StateMessage,
} from '../src/lib/model.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { Project } from '../src/proto/Project.ts'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'
import type { Thread } from '../src/proto/Thread.ts'

const machine = (id: string, status: Machine['status']): Machine => ({
  id,
  name: id,
  provider: 'existing',
  status,
  size: '',
  created_at: 1,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
})

const project = (id: string, default_machine?: string): Project => ({
  id,
  name: id,
  repos: [],
  default_machine,
  computer: default_machine,
  provider: 'existing',
  size: '',
  settings: {},
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 1,
})

const thread = (id: string, project: string, machine: string | undefined, status: Thread['status'], last_seq = 1): Thread => ({
  id,
  project,
  title: id,
  agent: 'claude',
  machine,
  cwd: '/home/alex/code',
  settings: {},
  status,
  last_seq,
  nested: false,
  last_reply_seq: last_seq,
  seen_seq: last_seq,
  created_at: 1,
  updated_at: 10,
})

const snapshot = (projects: Project[], machines: Machine[], threads: Thread[]): StateMessage => ({
  t: 'snapshot',
  projects,
  machines,
  threads,
  providers: [],
  picks: [],
  harnesses: [],
})

function online(): State {
  const s = initialState()
  reduce(
    s,
    snapshot([project('p-hub', 'm-laptop')], [machine('m-laptop', 'offline')], [thread('t-hub', 'p-hub', 'm-laptop', 'idle', 3)]),
    'hub',
  )
  reduce(
    s,
    snapshot(
      [project('p-local', 'm-laptop')],
      [machine('m-laptop', 'connected')],
      [thread('t-hub', 'p-local', 'm-laptop', 'running', 5), thread('t-new', 'p-local', 'm-laptop', 'idle')],
    ),
    'local',
  )
  return s
}

test('a local snapshot files local threads under the hub project for this computer', () => {
  const s = online()
  assert.equal(s.local.connected, true)
  assert.equal(s.local.machine, 'm-laptop')
  assert.deepEqual(Object.keys(s.projects), ['p-hub'])
  assert.equal(s.threads['t-new'].project, 'p-hub')
  assert.equal(s.threads['t-hub'].status, 'running')
  assert.equal(s.threads['t-hub'].last_seq, 5)
  assert.equal(s.machines['m-laptop'].status, 'connected')
  assert.ok(isLocalThread(s, 't-new'))
})

test('a hub update to a local thread keeps the status the local runner reports', () => {
  const s = online()
  reduce(s, { t: 'thread', thread: { ...thread('t-hub', 'p-hub', 'm-laptop', 'idle', 4), title: 'renamed' } }, 'hub')
  assert.equal(s.threads['t-hub'].title, 'renamed')
  assert.equal(s.threads['t-hub'].status, 'running')
  assert.equal(s.threads['t-hub'].last_seq, 5)
})

test('the hub saying this computer is offline does not override the live local runner', () => {
  const s = online()
  reduce(s, { t: 'machine', machine: machine('m-laptop', 'offline') }, 'hub')
  assert.equal(s.machines['m-laptop'].status, 'connected')
  s.local.connected = false
  reduce(s, { t: 'machine', machine: machine('m-laptop', 'offline') }, 'hub')
  assert.equal(s.machines['m-laptop'].status, 'offline')
})

test('an update keeps the same thread object and clears fields the new one lacks', () => {
  const s = online()
  const before = s.threads['t-hub']
  reduce(s, { t: 'thread', thread: { ...thread('t-hub', 'p-hub', 'm-laptop', 'idle'), pinned_at: 5 } }, 'hub')
  reduce(s, { t: 'thread', thread: thread('t-hub', 'p-hub', 'm-laptop', 'idle') }, 'hub')
  assert.equal(s.threads['t-hub'], before)
  assert.equal(s.threads['t-hub'].pinned_at, undefined)
})

test('a hub snapshot forgets working threads, a local one does not', () => {
  const s = online()
  reduce(s, { t: 'working', thread: 't-hub', agents: 1, commands: 0, since: 7 }, 'hub')
  reduce(s, snapshot([], [machine('m-laptop', 'connected')], []), 'local')
  assert.deepEqual(s.working['t-hub'], { agents: 1, commands: 0, since: 7 })
  reduce(
    s,
    snapshot([project('p-hub', 'm-laptop')], [machine('m-laptop', 'offline')], [thread('t-hub', 'p-hub', 'm-laptop', 'idle')]),
    'hub',
  )
  assert.equal(s.working['t-hub'], undefined)
})

test('removing a thread drops it from the source it came from', () => {
  const s = online()
  reduce(s, { t: 'thread_removed', thread: 't-new' }, 'local')
  assert.equal(s.threads['t-new'], undefined)
  assert.ok(!isLocalThread(s, 't-new'))
  reduce(s, snapshot([project('p-hub', 'm-laptop')], [machine('m-laptop', 'offline')], []), 'hub')
  assert.equal(s.threads['t-new'], undefined)
})

test('a project the hub removed stays gone after the local runner sends its next snapshot', () => {
  const s = online()
  reduce(s, { t: 'project', project: project('p-other') }, 'hub')
  reduce(s, { t: 'project_removed', project: 'p-other' }, 'hub')
  reduce(
    s,
    snapshot([project('p-local', 'm-laptop')], [machine('m-laptop', 'connected')], [thread('t-new', 'p-local', 'm-laptop', 'idle')]),
    'local',
  )
  assert.deepEqual(Object.keys(s.projects), ['p-hub'])
})

test('a message the hub could not deliver comes back to the draft', () => {
  const s = initialState()
  s.pending['t'] = [
    { id: 1, parts: [{ type: 'text', text: 'first' }], queued: false, client: 'a' },
    { id: 2, parts: [{ type: 'text', text: 'second' }], queued: true, client: 'b' },
  ]
  reduce(s, { t: 'not_sent', thread: 't', client_id: 'a' }, 'hub')
  assert.deepEqual(
    s.pending['t'].map((p) => p.id),
    [2],
  )
  assert.deepEqual(s.restore['t'], { texts: ['first'], replace: false })
  reduce(s, { t: 'queue', thread: 't', items: [] }, 'hub')
  assert.deepEqual(s.pending['t'], [])
})

test('a user message arriving settles the oldest message still sending', () => {
  const s = initialState()
  s.pending['t'] = [
    { id: 1, parts: [], queued: true },
    { id: 2, parts: [], queued: false },
    { id: 3, parts: [], queued: false },
  ]
  const said = (seq: number, id: string): StoredEvent => ({
    seq,
    ts: seq,
    kind: 'item_completed',
    turn: 'turn-1',
    item: { id, type: 'user_message', content: [{ type: 'text', text: id }] },
  })
  const known = [said(1, 'u1')]
  takeEvents(s, 't', userMessages(known), [said(2, 'u1'), said(3, 'u2')])
  assert.deepEqual(
    s.pending['t'].map((p) => p.id),
    [1, 3],
  )
})

test('cached snapshot hydrates before live data arrives and never overwrites a live snapshot', () => {
  const s = initialState()
  const cachedSnap = snapshot(
    [project('p-cached')],
    [machine('m-cached', 'offline')],
    [thread('t-cached', 'p-cached', 'm-cached', 'idle', 2)],
  )
  if (cachedSnap.t !== 'snapshot') throw new Error('expected snapshot')
  hydrateSnapshot(s, cachedSnap, { sent: { 't-cached': 99 } })
  assert.equal(s.hubLoaded, true)
  assert.equal(s.hubSynced, false)
  assert.equal(s.threads['t-cached'].last_seq, 2)
  assert.equal(s.sent['t-cached'], 99)

  const staleSnap = snapshot([project('p-stale')], [], [])
  if (staleSnap.t !== 'snapshot') throw new Error('expected snapshot')
  hydrateSnapshot(s, staleSnap, { sent: { 't-cached': 1 } })
  assert.equal(s.projects['p-stale'], undefined)
  assert.equal(s.projects['p-cached']?.id, 'p-cached')
  assert.equal(s.sent['t-cached'], 99)

  reduce(
    s,
    snapshot([project('p-cached')], [machine('m-cached', 'connected')], [thread('t-new-live', 'p-cached', 'm-cached', 'idle', 1)]),
    'hub',
  )
  assert.equal(s.hubSynced, true)
  assert.equal(s.threads['t-new-live']?.id, 't-new-live')
})
