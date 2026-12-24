import { test, mock } from 'node:test'
import assert from 'node:assert/strict'
import type { CorraDesktopApi } from '../src/lib/bridge.ts'
import { Conn } from '../src/lib/conn.ts'
import { chooseConnection, RunnerPipeSocket } from '../src/lib/runner.ts'

type LocalPipeApi = CorraDesktopApi['local']

function fakePipe() {
  const lineListeners = new Set<(e: { pipe: number; line: string }) => void>()
  const upListeners = new Set<(e: { pipe: number; up: boolean }) => void>()
  const sent: string[] = []
  let opens = 0
  let closes = 0
  let current = 0
  const api: LocalPipeApi = {
    state: async () => null,
    open: async (pipe: number) => {
      opens++
      current = pipe
    },
    send: async (pipe: number, line: string) => {
      if (pipe === current) sent.push(line)
    },
    close: async () => {
      closes++
    },
    onLine: (cb) => {
      lineListeners.add(cb)
      return () => {
        lineListeners.delete(cb)
      }
    },
    onConnected: (cb) => {
      upListeners.add(cb)
      return () => {
        upListeners.delete(cb)
      }
    },
    onChanged: () => () => {},
  }
  return {
    api,
    sent,
    opens: () => opens,
    closes: () => closes,
    current: () => current,
    emitLine(line: string, pipe = current) {
      for (const cb of Array.from(lineListeners)) cb({ pipe, line })
    },
    emitConnected(up: boolean, pipe = current) {
      for (const cb of Array.from(upListeners)) cb({ pipe, up })
    },
  }
}

const snapshotLine = JSON.stringify({ t: 'snapshot', projects: [], machines: [], threads: [], providers: [], picks: [], harnesses: [] })

test('use_hub goes first on every pipe open and other calls wait for its answer', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const pipe = fakePipe()
  let opened = 0
  const conn = new Conn(
    () => '',
    () => {},
    () => opened++,
    undefined,
    undefined,
    undefined,
    () => new RunnerPipeSocket(pipe.api, true),
  )
  const first = conn.call({ op: 'list_env' })
  first.catch(() => {})
  pipe.emitConnected(true)
  assert.equal(pipe.sent.length, 1)
  assert.deepEqual(JSON.parse(pipe.sent[0]), { op: 'use_hub', token: '', catches_up: true, id: 0 })
  assert.equal(opened, 0)
  pipe.emitLine(JSON.stringify({ t: 'reply', id: 0, ok: null }))
  assert.equal(opened, 1)
  assert.equal(pipe.sent.length, 2)
  assert.equal(JSON.parse(pipe.sent[1]).op, 'list_env')

  pipe.emitConnected(false)
  await Promise.resolve()
  pipe.emitConnected(true)
  assert.equal(pipe.sent.length, 3)
  assert.deepEqual(JSON.parse(pipe.sent[2]), { op: 'use_hub', token: '', catches_up: true, id: 0 })
  const queued = conn.call({ op: 'send', thread: 't', input: [], queue: false, client_id: 'c' })
  assert.equal(pipe.sent.length, 3)
  pipe.emitLine(JSON.stringify({ t: 'reply', id: 0, ok: null }))
  assert.equal(pipe.sent.length, 4)
  const sendLine = JSON.parse(pipe.sent[3]) as { id: number; op: string }
  assert.equal(sendLine.op, 'send')
  pipe.emitLine(JSON.stringify({ t: 'reply', id: sendLine.id, ok: { queued: false } }))
  assert.deepEqual(await queued, { queued: false })
  conn.close()
  mock.timers.reset()
})

test('a linked pipe passes nothing on before use_hub is answered, and an older pipe is never heard', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const pipe = fakePipe()
  const got: string[] = []
  const conn = new Conn(
    () => '',
    (m) => got.push(m.t),
    () => {},
    undefined,
    undefined,
    undefined,
    () => new RunnerPipeSocket(pipe.api, true),
  )
  pipe.emitConnected(true)
  pipe.emitLine(snapshotLine)
  assert.deepEqual(got, [])
  pipe.emitLine(JSON.stringify({ t: 'reply', id: 0, ok: null }))
  pipe.emitLine(snapshotLine)
  assert.deepEqual(got, ['snapshot'])

  const first = pipe.current()
  pipe.emitConnected(false)
  await Promise.resolve()
  assert.notEqual(pipe.current(), first)
  const before = pipe.sent.length
  pipe.emitConnected(true, first)
  pipe.emitLine(JSON.stringify({ t: 'reply', id: 0, ok: null }), first)
  pipe.emitLine(snapshotLine, first)
  assert.equal(pipe.sent.length, before)
  assert.deepEqual(got, ['snapshot'])
  pipe.emitConnected(true)
  assert.deepEqual(JSON.parse(pipe.sent.at(-1)!), { op: 'use_hub', token: '', catches_up: true, id: 0 })
  conn.close()
})

test('a reply after a reconnect resolves the right call and in-flight sends go again', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const pipe = fakePipe()
  const conn = new Conn(
    () => '',
    () => {},
    () => {},
    undefined,
    undefined,
    undefined,
    () => new RunnerPipeSocket(pipe.api, true),
  )
  const open = () => {
    pipe.emitConnected(true)
    pipe.emitLine(JSON.stringify({ t: 'reply', id: 0, ok: null }))
  }
  open()
  const sending = conn.call({ op: 'send', thread: 't', input: [], queue: false, client_id: 'c2' })
  const sentSend = JSON.parse(pipe.sent.at(-1)!) as { id: number; client_id: string; op: string }
  const stopping = conn.call({ op: 'interrupt', thread: 't' })
  const stopped = stopping.then(
    () => false,
    () => true,
  )
  pipe.emitConnected(false)
  await Promise.resolve()
  open()
  const again = pipe.sent
    .map((l) => JSON.parse(l) as { id: number; op: string; client_id?: string })
    .filter((m) => m.op === 'send')
    .at(-1)!
  assert.equal(again.id, sentSend.id)
  assert.equal(again.client_id, 'c2')
  const fresh = conn.call({ op: 'list_env' })
  const freshLine = JSON.parse(pipe.sent.at(-1)!) as { id: number; op: string }
  assert.notEqual(freshLine.id, again.id)
  pipe.emitLine(JSON.stringify({ t: 'reply', id: again.id, ok: { queued: true } }))
  assert.deepEqual(await sending, { queued: true })
  pipe.emitLine(JSON.stringify({ t: 'reply', id: freshLine.id, ok: [] }))
  assert.deepEqual(await fresh, [])
  assert.equal(await stopped, true)
  conn.close()
  mock.timers.reset()
})

test('the signed-out message signs the app out and stops reconnecting', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const pipe = fakePipe()
  let opened = 0
  let signedOut = 0
  const conn = new Conn(
    () => '',
    () => {},
    () => opened++,
    undefined,
    undefined,
    () => signedOut++,
    () => new RunnerPipeSocket(pipe.api, false),
  )
  pipe.emitConnected(true)
  assert.equal(opened, 1)
  const waiting = conn.call({ op: 'sessions' })
  pipe.emitLine(JSON.stringify({ t: 'signed_out' }))
  await assert.rejects(waiting)
  assert.equal(signedOut, 1)
  assert.equal(conn.state(), 'closed')
  assert.ok(pipe.closes() > 0)
  mock.timers.tick(60_000)
  assert.equal(pipe.opens(), 1)
  conn.close()
  mock.timers.reset()
})

test('Desktop boot picks the linked runner, the local-only runner, or the hub', () => {
  const runner = (hub_url: string) => ({ hub_url })
  assert.deepEqual(chooseConnection('https://hub.test', runner('https://hub.test/')), {
    kind: 'runner',
    linked: true,
    hubUrl: 'https://hub.test',
  })
  assert.deepEqual(chooseConnection(null, runner('')), {
    kind: 'runner',
    linked: false,
    hubUrl: null,
  })
  assert.deepEqual(chooseConnection('https://hub.test', null), {
    kind: 'hub',
    hubUrl: 'https://hub.test',
  })
  assert.deepEqual(chooseConnection('https://other.test', runner('https://hub.test')), {
    kind: 'hub',
    hubUrl: 'https://other.test',
  })
  assert.deepEqual(chooseConnection('https://hub.test', runner('')), {
    kind: 'hub',
    hubUrl: 'https://hub.test',
  })
  assert.deepEqual(chooseConnection(null, null), { kind: 'none' })
})

test('Desktop links the runner across loopback aliases of the same hub', () => {
  const runner = (hub_url: string) => ({ hub_url })
  const linked = (active: string, reported: string) =>
    assert.deepEqual(chooseConnection(active, runner(reported)), {
      kind: 'runner',
      linked: true,
      hubUrl: active,
    })
  const separate = (active: string, reported: string) =>
    assert.deepEqual(chooseConnection(active, runner(reported)), {
      kind: 'hub',
      hubUrl: active,
    })
  const aliases = ['http://localhost:7830', 'http://127.0.0.1:7830', 'http://[::1]:7830']
  for (const active of aliases) {
    for (const reported of aliases) linked(active, reported)
  }
  linked('http://localhost:7830', 'HTTP://LOCALHOST:7830/')
  linked('http://127.0.0.1:7830', 'http://localhost:7830//')
  linked('http://localhost:7830', 'http://[0:0:0:0:0:0:0:1]:7830')
  linked('http://localhost', 'http://127.0.0.1:80/')
  linked('http://127.0.0.1:80', 'http://[::1]')
  linked('https://localhost:443', 'https://127.0.0.1')
  linked('https://[::1]', 'https://localhost:443/')
  linked('http://localhost:7830', '  http://127.0.0.1:7830/  ')

  separate('http://127.0.0.1:7830', 'http://localhost:7831')
  separate('http://localhost:7830', 'http://localhost:7831')
  separate('http://localhost:80', 'http://127.0.0.1:8080')
  separate('http://localhost:7830', 'https://localhost:7830')
  separate('https://127.0.0.1:7830', 'http://localhost:7830')
  separate('http://localhost:7830', 'https://[::1]:7830')
  separate('http://localhost:7830', 'http://192.168.1.10:7830')
  separate('http://localhost:7830', 'http://127.0.0.2:7830')
  separate('http://localhost:7830', 'http://0.0.0.0:7830')
})

test('Desktop links non-loopback hubs by their normalized scheme, host, and port', () => {
  const runner = (hub_url: string) => ({ hub_url })
  const linked = (active: string, reported: string) =>
    assert.deepEqual(chooseConnection(active, runner(reported)), {
      kind: 'runner',
      linked: true,
      hubUrl: active,
    })
  const separate = (active: string, reported: string) =>
    assert.deepEqual(chooseConnection(active, runner(reported)), {
      kind: 'hub',
      hubUrl: active,
    })
  linked('https://hub.test', 'https://hub.test/')
  linked('https://hub.test', 'https://HUB.TEST:443')
  linked('https://hub.test:8443', 'https://hub.test:8443/')
  linked('http://hub.test', 'http://hub.test:80/')
  separate('https://hub.test', 'https://hub.test:8443')
  separate('https://hub.test', 'http://hub.test')
  separate('https://hub.test:443', 'https://hub.test:8443')
  separate('https://hub.test', 'https://other.test')
})
