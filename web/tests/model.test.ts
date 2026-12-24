import assert from 'node:assert/strict'
import test from 'node:test'
import {
  computerLink,
  hydrateSnapshot,
  initialState,
  isLocalThread,
  reduce,
  restoreLost,
  settlePending,
  takeBack,
  takenBy,
  takeEvents,
  type StateMessage,
} from '../src/lib/model.ts'
import type { LocalState } from '../src/proto/LocalState.ts'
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

const snapshot = (projects: Project[], machines: Machine[], threads: Thread[], local?: LocalState): StateMessage => ({
  t: 'snapshot',
  projects,
  machines,
  threads,
  ...(local ? { local } : {}),
  providers: [],
  picks: [],
  harnesses: [],
  logins: [],
  accounts: [],
  servers: [],
  choices: [],
})

const localState = (overrides: Partial<LocalState> = {}): LocalState => ({
  hub_connected: true,
  hub_url: 'https://hub.example.test',
  unsynced_events: 0,
  machine_id: 'm-laptop',
  project_id: 'p-own',
  recent_folders: [],
  ...overrides,
})

const wire = (value: unknown): StateMessage => JSON.parse(JSON.stringify(value))

test('a snapshot keeps the runner local state in state.local', () => {
  const s = initialState()
  s.connection = 'runner-linked'
  reduce(
    s,
    snapshot(
      [project('p-own', 'm-laptop')],
      [machine('m-laptop', 'offline')],
      [],
      localState({ hub_connected: false, unsynced_events: 3, recent_folders: ['/home/alex/code'] }),
    ),
  )
  assert.equal(s.local.connected, true)
  assert.equal(s.local.hubConnected, false)
  assert.equal(s.local.unsynced, 3)
  assert.equal(s.local.hubUrl, 'https://hub.example.test')
  assert.equal(s.local.machine, 'm-laptop')
  assert.equal(s.local.project, 'p-own')
  assert.deepEqual(s.local.recentFolders, ['/home/alex/code'])
  assert.equal(s.machines['m-laptop'].status, 'connected')
})

test('a thread on the runner machine is the laptop and other threads are not', () => {
  const s = initialState()
  reduce(
    s,
    snapshot(
      [project('p-own', 'm-laptop'), project('p-cloud')],
      [machine('m-laptop', 'connected'), machine('m-cloud', 'connected')],
      [
        thread('t-own', 'p-own', 'm-laptop', 'idle'),
        thread('t-cloud', 'p-cloud', 'm-cloud', 'idle'),
        thread('t-unknown', 'p-cloud', undefined, 'idle'),
      ],
      localState(),
    ),
  )
  assert.equal(isLocalThread(s, 't-own'), true)
  assert.equal(isLocalThread(s, 't-cloud'), false)
  assert.equal(isLocalThread(s, 't-unknown'), false)
  s.local.machine = null
  assert.equal(isLocalThread(s, 't-own'), false)
})

test('a machine that is done updating stops saying so', () => {
  const s = initialState()
  const m = machine('m-cloud', 'connected')
  reduce(s, snapshot([], [{ ...m, updating: { state: 'updating' }, agents_wanted: ['claude'] }], []))
  reduce(s, { t: 'machine', machine: m })
  assert.equal(s.machines['m-cloud'].updating, undefined)
  assert.equal(s.machines['m-cloud'].agents_wanted, undefined)
})

test('a hub machine update does not override a connected runner machine', () => {
  const s = initialState()
  s.connection = 'runner-linked'
  reduce(s, snapshot([project('p-own', 'm-laptop')], [machine('m-laptop', 'connected')], [], localState()))
  reduce(s, { t: 'machine', machine: machine('m-laptop', 'offline') })
  assert.equal(s.machines['m-laptop'].status, 'connected')
  s.connection = 'hub'
  reduce(s, { t: 'machine', machine: machine('m-laptop', 'offline') })
  assert.equal(s.machines['m-laptop'].status, 'offline')
})

test('a project update from the hub clears optional fields it omits or nulls', () => {
  const wire = (value: unknown): StateMessage => JSON.parse(JSON.stringify(value))
  const full = {
    id: 'p-1',
    name: 'p',
    icon: '1'.repeat(64),
    repos: [],
    default_machine: 'm-1',
    computer: 'm-1',
    provider: 'existing',
    kind: 'k',
    size: '',
    settings: {},
    path: '/work',
    rules: '',
    tools: [],
    packages: [],
    script: '',
    env: [],
    allow_main: false,
    trusted: false,
    created_at: 1,
  }
  const bare = {
    id: 'p-1',
    name: 'renamed',
    repos: [],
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
  }
  for (const cleared of [bare, { ...bare, icon: null, default_machine: null, computer: null, kind: null, path: null }]) {
    const s = initialState()
    reduce(s, wire({ t: 'snapshot', projects: [full], machines: [], threads: [], providers: [], picks: [], harnesses: [], choices: [] }))
    const before = s.projects['p-1']
    reduce(s, wire({ t: 'project', project: cleared }))
    assert.equal(s.projects['p-1'], before)
    assert.equal(s.projects['p-1'].name, 'renamed')
    assert.equal(s.projects['p-1'].icon, undefined)
    assert.equal(s.projects['p-1'].default_machine, undefined)
    assert.equal(s.projects['p-1'].computer, undefined)
    assert.equal(s.projects['p-1'].kind, undefined)
    assert.equal(s.projects['p-1'].path, undefined)
  }
})

test('an update keeps the same thread object and clears fields the new one lacks', () => {
  const s = initialState()
  reduce(s, snapshot([project('p-hub')], [machine('m-laptop', 'connected')], [thread('t-hub', 'p-hub', 'm-laptop', 'idle')]))
  const before = s.threads['t-hub']
  reduce(s, { t: 'thread', thread: { ...thread('t-hub', 'p-hub', 'm-laptop', 'idle'), pinned_at: 5 } })
  reduce(s, { t: 'thread', thread: thread('t-hub', 'p-hub', 'm-laptop', 'idle') })
  assert.equal(s.threads['t-hub'], before)
  assert.equal(s.threads['t-hub'].pinned_at, undefined)
})

test('a snapshot forgets working and sent markers', () => {
  const s = initialState()
  reduce(s, snapshot([project('p-hub')], [machine('m-laptop', 'connected')], [thread('t-hub', 'p-hub', 'm-laptop', 'idle')]))
  reduce(s, { t: 'working', thread: 't-hub', agents: 1, commands: 0, since: 7 })
  reduce(s, { t: 'sent', thread: 't-hub', at: 9 })
  reduce(s, snapshot([project('p-hub')], [machine('m-laptop', 'connected')], []))
  assert.equal(s.working['t-hub'], undefined)
  assert.equal(s.sent['t-hub'], undefined)
  assert.equal(s.threads['t-hub'], undefined)
})

test('removing a thread drops it and a removed project stays gone from the next snapshot', () => {
  const s = initialState()
  reduce(
    s,
    snapshot(
      [project('p-hub', 'm-laptop'), project('p-other')],
      [machine('m-laptop', 'connected')],
      [thread('t-hub', 'p-hub', 'm-laptop', 'idle'), thread('t-new', 'p-hub', 'm-laptop', 'idle')],
    ),
  )
  reduce(s, { t: 'project_removed', project: 'p-other' })
  reduce(s, { t: 'thread_removed', thread: 't-new' })
  assert.equal(s.threads['t-new'], undefined)
  assert.equal(s.projects['p-other'], undefined)
  assert.equal(isLocalThread(s, 't-new'), false)
})

test('computerLink reads this computer from one snapshot and the runner local state', () => {
  const local = { machine: 'm-local', hubUrl: 'https://hub.example.test' }
  const origin = 'https://hub.example.test'
  const snap = (machines: Machine[]) => ({ machines })
  assert.deepEqual(computerLink(null, { machine: null, hubUrl: '' }, origin), { kind: 'none' })
  assert.deepEqual(computerLink(null, local, origin), { kind: 'unknown' })
  assert.deepEqual(computerLink(snap([machine('m-local', 'offline')]), local, origin), { kind: 'paired' })
  assert.deepEqual(computerLink(snap([machine('m-local', 'destroyed')]), local, origin), { kind: 'unpaired' })
  assert.deepEqual(computerLink(snap([machine('m-other', 'connected')]), local, origin), { kind: 'unpaired' })
  assert.deepEqual(computerLink(snap([]), local, 'https://other.example.test'), {
    kind: 'elsewhere',
    hub: 'hub.example.test',
  })
})

test('a message the hub could not deliver comes back to the draft', () => {
  const s = initialState()
  s.pending['t'] = [
    { id: 1, parts: [{ type: 'text', text: 'first' }], queued: false, client: 'a', at: 1 },
    { id: 2, parts: [{ type: 'text', text: 'second' }], queued: true, client: 'b', at: 1 },
  ]
  reduce(s, { t: 'not_sent', thread: 't', client_id: 'a' })
  assert.deepEqual(
    s.pending['t'].map((p) => p.id),
    [2],
  )
  assert.deepEqual(s.restore['t'], { parts: [[{ type: 'text', text: 'first' }]], replace: false })
  reduce(s, { t: 'queue', thread: 't', items: [{ id: 'other', input: [], at: 1 }] })
  assert.equal(s.pending['t'].length, 1, 'a message still on its way left the tray')
  reduce(s, { t: 'queue', thread: 't', items: [{ id: 'b', input: [{ type: 'text', text: 'second' }], at: 1 }] })
  assert.deepEqual(s.pending['t'], [])
})

test('a queued offline message the hub rejects comes back to the draft even after the queue clears', () => {
  const s = initialState()
  s.queues['t'] = [{ id: 'offline', input: [{ type: 'text', text: 'saved offline' }], at: 1 }]
  reduce(s, { t: 'queue', thread: 't', items: [] })
  reduce(s, { t: 'not_sent', thread: 't', client_id: 'offline', input: [{ type: 'text', text: 'saved offline' }] })
  assert.deepEqual(s.queues['t'], [])
  assert.deepEqual(s.restore['t'], { parts: [[{ type: 'text', text: 'saved offline' }]], replace: false })
})

test('a sent message settles the moment its own turn or its own words arrive, not for anyone else', () => {
  const s = initialState()
  const waiting = (id: number, client: string, queued = false) => ({ id, client, parts: [], queued, at: 1 })
  const left = () => s.pending['t'].map((p) => p.client)
  const said = (seq: number, id: string): StoredEvent => ({
    seq,
    ts: seq,
    kind: 'item_completed',
    turn: 'one',
    item: { id: `${id}:input`, type: 'user_message', content: [{ type: 'text', text: id }] },
  })
  s.pending['t'] = [waiting(1, 'queued', true), waiting(2, 'one'), waiting(3, 'two')]
  takeEvents(s, 't', [said(1, 'from-my-phone')])
  assert.deepEqual(left(), ['queued', 'one', 'two'])
  takeEvents(s, 't', [{ seq: 2, ts: 2, kind: 'turn_started', turn: 'one', input: [{ type: 'text', text: 'one' }], settings: {} }])
  assert.deepEqual(left(), ['queued', 'two'], 'the turn and the bubble that waits for it would both show')
  takeEvents(s, 't', [said(3, 'one'), said(4, 'two')])
  assert.deepEqual(left(), ['queued'])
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

  reduce(s, snapshot([project('p-cached')], [machine('m-cached', 'connected')], [thread('t-new-live', 'p-cached', 'm-cached', 'idle', 1)]))
  assert.equal(s.hubSynced, true)
  assert.equal(s.threads['t-new-live']?.id, 't-new-live')
})

test('a thread update clears started_by and worktree when the hub omits them', () => {
  const s = initialState()
  const base = thread('t-hub', 'p-hub', 'm-laptop', 'idle')
  reduce(
    s,
    snapshot(
      [project('p-hub')],
      [machine('m-laptop', 'connected')],
      [{ ...base, started_by: 'parent', worktree: { path: '/work', branch: 'feature' } }],
    ),
  )
  reduce(s, wire({ t: 'thread', thread: base }))
  assert.equal(s.threads['t-hub'].started_by, undefined)
  assert.equal(s.threads['t-hub'].worktree, undefined)
})

test('a machine update clears optional fields the hub omits', () => {
  const s = initialState()
  const full: Machine = {
    ...machine('m-cloud', 'connected'),
    kind: 'vm',
    project: 'p-hub',
    info: {
      hostname: 'cloud',
      os: 'Linux',
      cpus: 2,
      memory_mb: 1024,
      runner_version: '1',
      home: '/root',
      agents: [],
      disk_used_mb: 0,
    },
    last_seen: 5,
    expires_at: 9,
  }
  reduce(s, snapshot([project('p-hub')], [full], []))
  reduce(s, wire({ t: 'machine', machine: { ...machine('m-cloud', 'destroyed'), ephemeral: true } }))
  const m = s.machines['m-cloud']
  assert.equal(m.kind, undefined)
  assert.equal(m.project, undefined)
  assert.equal(m.info, undefined)
  assert.equal(m.last_seen, undefined)
  assert.equal(m.expires_at, undefined)
})

test('a usage update clears an error the hub omits', () => {
  const s = initialState()
  reduce(
    s,
    wire({
      t: 'usage',
      usage: { agent: 'claude', updated_at: 1, windows: [], error: 'boom', refreshable: true, complete: true },
    }),
  )
  assert.equal(s.usage.claude?.error, 'boom')
  reduce(s, wire({ t: 'usage', usage: { agent: 'claude', updated_at: 2, windows: [], refreshable: true, complete: true } }))
  assert.equal(s.usage.claude?.error, undefined)
})

test('a message whose turn shows before the hub says it was not queued leaves the tray', () => {
  const s = initialState()
  const parts = [{ type: 'text' as const, text: 'go on' }]
  s.pending['t'] = [
    { id: 1, parts, queued: true, client: 'ran', at: 1 },
    { id: 2, parts, queued: true, client: 'still-going', at: 1 },
    { id: 3, parts, queued: true, client: 'held', at: 1 },
  ]
  const events: StoredEvent[] = [{ seq: 1, ts: 1, kind: 'turn_started', turn: 'ran', input: parts, settings: {} }]
  takeEvents(s, 't', events)
  settlePending(s, 't', 1, false, events)
  settlePending(s, 't', 2, false, events)
  settlePending(s, 't', 3, true, events)
  assert.deepEqual(
    s.pending['t'].map((p) => [p.client, p.queued]),
    [['still-going', false]],
  )
  assert.deepEqual(takenBy(s, 't'), ['still-going'])
})

test('a message a stop hands back goes to the composer and leaves the tray', () => {
  const s = initialState()
  const sent = (id: number, client: string) => ({ id, client, parts: [{ type: 'text' as const, text: client }], queued: false, at: 1 })
  s.pending['t'] = [sent(1, 'returned'), sent(2, 'read')]
  takeBack(s, 't', JSON.parse('[{ "at": 1, "id": "returned", "input": [{ "text": "returned", "type": "text" }] }]'))
  assert.deepEqual(
    s.pending['t'].map((p) => p.client),
    ['read'],
  )
  assert.deepEqual(s.restore['t']?.parts, [[{ type: 'text', text: 'returned' }]])
})

test('a message another device takes back leaves the tray, and one lost while away goes to the composer', () => {
  const s = initialState()
  const sent = (id: number, client: string) => ({ id, client, parts: [{ type: 'text' as const, text: client }], queued: false, at: 1 })
  s.pending['t'] = [sent(1, 'stopped elsewhere'), sent(2, 'failed while away'), sent(3, 'on its way')]
  reduce(s, { t: 'taken_back', thread: 't', messages: ['stopped elsewhere'] })
  assert.deepEqual(s.restore, {})
  restoreLost(s, 't', ['failed while away'])
  assert.deepEqual(
    s.pending['t'].map((p) => p.client),
    ['on its way'],
  )
  assert.deepEqual(s.restore['t']?.parts, [[{ type: 'text', text: 'failed while away' }]])
})

test('losing the hub keeps the order, the settled threads and the settings the app already has', () => {
  const s = initialState()
  const threads = [thread('here', 'p', 'laptop', 'idle'), thread('cloud', 'p', 'm', 'idle')]
  const settled = { ...thread('old', 'p', 'm', 'idle'), settled_at: 5 }
  const local = (hub_connected: boolean): LocalState => ({ hub_url: 'h', hub_connected, unsynced_events: 0, recent_folders: [] })
  const base = {
    t: 'snapshot' as const,
    harnesses: [],
    choices: [],
    projects: [project('p')],
    machines: [machine('m', 'connected'), machine('laptop', 'connected')],
  }
  const picks = [{ agent: 'claude' as const, model: 'opus' }]
  reduce(s, {
    ...base,
    threads: [...threads, settled],
    providers: [],
    picks,
    logins: ['claude'],
    accounts: [],
    servers: [],
    local: local(true),
  })
  reduce(s, { t: 'sent', thread: 'cloud', at: 7 })
  reduce(s, {
    ...base,
    threads: [{ ...threads[0]!, title: 'renamed here' }, threads[1]!],
    providers: [],
    picks: [],
    logins: [],
    accounts: [],
    servers: [],
    local: local(false),
  })
  assert.deepEqual(Object.keys(s.threads).sort(), ['cloud', 'here', 'old'])
  assert.equal(s.threads.here!.title, 'renamed here')
  assert.deepEqual([s.sent.cloud, s.picks.claude?.model, s.logins], [7, 'opus', ['claude']])
  assert.equal(s.local.hubConnected, false)
  reduce(s, { ...base, threads, providers: [], picks, logins: ['claude'], accounts: [], servers: [], local: local(true) })
  assert.deepEqual(Object.keys(s.threads).sort(), ['cloud', 'here'])
  assert.equal(s.sent.cloud, 7, 'the order jumped while the hub sent it again')
})
