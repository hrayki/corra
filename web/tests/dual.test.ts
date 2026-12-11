import assert from 'node:assert/strict'
import test from 'node:test'
import { computerLink, mergeSources, pickTransport, type SourceSnapshot } from '../src/lib/dual.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { Project } from '../src/proto/Project.ts'
import type { Thread } from '../src/proto/Thread.ts'

const machine = (id: string, name: string, provider: string, status: Machine['status']): Machine => ({
  id,
  name,
  provider,
  status,
  size: '',
  created_at: 1,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
})

const project = (id: string, name: string, provider: string, default_machine?: string): Project => ({
  id,
  name,
  repos: [],
  default_machine,
  computer: provider === 'existing' ? default_machine : undefined,
  provider,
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

const thread = (id: string, projectId: string, machineId: string | undefined, status: Thread['status'], last_seq = 1): Thread => ({
  id,
  project: projectId,
  title: id,
  agent: 'claude',
  machine: machineId,
  cwd: '/home/alex/code/corra',
  settings: {},
  status,
  last_seq,
  nested: false,
  last_reply_seq: last_seq,
  seen_seq: last_seq,
  created_at: 1,
  updated_at: 10,
})

test('offline startup with only local daemon produces a complete snapshot', () => {
  const local: SourceSnapshot = {
    machines: [machine('m-local', 'laptop', 'existing', 'connected')],
    projects: [project('p-local', 'laptop', 'existing', 'm-local')],
    threads: [thread('t-1', 'p-local', 'm-local', 'running', 5)],
  }
  const merged = mergeSources(null, local)
  assert.equal(merged.machines.length, 1)
  assert.equal(merged.machines[0].status, 'connected')
  assert.equal(merged.projects.length, 1)
  assert.equal(merged.threads.length, 1)
  assert.equal(merged.localMachineId, 'm-local')
  assert.ok(merged.localThreadIds.has('t-1'))
})

test("a local thread joins its computer's own project, not another placed on that computer", () => {
  const hub: SourceSnapshot = {
    machines: [machine('m-local', 'laptop', 'existing', 'offline')],
    projects: [
      { ...project('p-app', 'app', 'existing', 'm-local'), computer: undefined, created_at: 0 },
      project('p-own', 'laptop', 'existing', 'm-local'),
    ],
    threads: [],
  }
  const local: SourceSnapshot = {
    machines: [machine('m-local', 'laptop', 'existing', 'connected')],
    projects: [project('p-local', 'laptop', 'existing', 'm-local')],
    threads: [thread('t-offline', 'p-local', 'm-local', 'idle')],
  }
  const merged = mergeSources(hub, local)
  assert.equal(merged.threads.find((t) => t.id === 't-offline')?.project, 'p-own')
})

test('online merge combines cloud projects with local computer without duplicating synced threads', () => {
  const hub: SourceSnapshot = {
    machines: [machine('m-cloud', 'modal-web', 'modal', 'asleep'), machine('m-local', 'laptop', 'existing', 'offline')],
    projects: [project('p-cloud', 'website', 'modal'), project('p-hub-pc', 'laptop', 'existing', 'm-local')],
    threads: [thread('t-cloud', 'p-cloud', 'm-cloud', 'idle', 3), thread('t-synced', 'p-hub-pc', 'm-local', 'idle', 2)],
  }
  const local: SourceSnapshot = {
    machines: [machine('m-local', 'laptop', 'existing', 'connected')],
    projects: [project('p-local-synth', 'laptop', 'existing', 'm-local')],
    threads: [
      thread('t-synced', 'p-local-synth', 'm-local', 'running', 4),
      thread('t-offline-only', 'p-local-synth', 'm-local', 'idle', 2),
    ],
  }

  const merged = mergeSources(hub, local)
  assert.equal(merged.projects.length, 2)
  assert.equal(merged.machines.find((m) => m.id === 'm-local')?.status, 'connected')
  assert.equal(merged.threads.length, 3)

  const synced = merged.threads.find((t) => t.id === 't-synced')!
  assert.equal(synced.project, 'p-hub-pc')
  assert.equal(synced.status, 'running')
  assert.equal(synced.last_seq, 4)

  const offlineOnly = merged.threads.find((t) => t.id === 't-offline-only')!
  assert.equal(offlineOnly.project, 'p-hub-pc')
})

test('pickTransport routes local threads and folders locally and cloud ops to the hub', () => {
  const ctx = {
    hubConnected: true,
    localConnected: true,
    localMachineId: 'm-local',
    localProjectId: 'p-local',
    isLocalThread: (id: string) => id === 't-local',
    isLocalProject: (id: string) => id === 'p-local' || id === 'p-hub-pc',
  }

  assert.equal(pickTransport({ op: 'send', thread: 't-local', input: [], queue: false }, ctx), 'local')
  assert.equal(pickTransport({ op: 'read_file', thread: 't-local', path: 'README.md' }, ctx), 'local')
  assert.equal(pickTransport({ op: 'send', thread: 't-cloud', input: [], queue: false }, ctx), 'hub')
  assert.equal(pickTransport({ op: 'list_folders', machine: 'm-local', path: '' }, ctx), 'local')
  assert.equal(pickTransport({ op: 'list_folders', machine: 'm-other', path: '' }, ctx), 'hub')
  assert.equal(pickTransport({ op: 'create_thread', project: 'p-hub-pc', agent: 'claude', settings: {}, input: [] }, ctx), 'local')
  assert.equal(pickTransport({ op: 'create_thread', project: 'p-cloud', agent: 'claude', settings: {}, input: [] }, ctx), 'hub')
  assert.equal(pickTransport({ op: 'hub_version', check: true }, ctx), 'hub')

  assert.equal(pickTransport({ op: 'list_folders', machine: 'm-local', path: '' }, { ...ctx, hubConnected: false }), 'local')
  assert.equal(pickTransport({ op: 'changes', thread: 't-cloud' }, { ...ctx, hubConnected: false }), 'hub')
  assert.equal(pickTransport({ op: 'get_settings' }, { ...ctx, hubConnected: false }), 'local')
  assert.equal(pickTransport({ op: 'send', thread: 't-local', input: [], queue: false }, { ...ctx, localConnected: false }), 'hub')
})

test('this computer counts as paired only when the hub lists its runner', () => {
  const local: SourceSnapshot = {
    machines: [machine('m-local', 'laptop', 'existing', 'connected')],
    projects: [project('p-local', 'laptop', 'existing', 'm-local')],
    threads: [],
  }
  const hub = (machines: Machine[]): SourceSnapshot => ({ machines, projects: [], threads: [] })
  const origin = 'https://hub.example.test'

  assert.deepEqual(computerLink(null, null, '', origin), { kind: 'none' })
  assert.deepEqual(computerLink(null, local, '', origin), { kind: 'unknown' })
  assert.deepEqual(computerLink(hub([machine('m-local', 'laptop', 'existing', 'offline')]), local, origin, origin), {
    kind: 'paired',
  })
  assert.deepEqual(computerLink(hub([machine('m-local', 'laptop', 'existing', 'destroyed')]), local, origin, origin), {
    kind: 'unpaired',
  })
  assert.deepEqual(computerLink(hub([machine('m-other', 'desk', 'existing', 'connected')]), local, '', origin), {
    kind: 'unpaired',
  })
  assert.deepEqual(computerLink(hub([]), local, 'https://other.example.test/', origin), {
    kind: 'elsewhere',
    hub: 'other.example.test',
  })
})
