import { test, mock } from 'node:test'
import assert from 'node:assert/strict'

class FakeSocket {
  static all: FakeSocket[] = []
  static OPEN = 1
  readyState = 0
  sent: string[] = []
  onopen?: () => void
  onclose?: (ev?: { code: number }) => void
  onmessage?: (ev: { data: string }) => void
  constructor() {
    FakeSocket.all.push(this)
  }
  send(m: string) {
    this.sent.push(m)
  }
  close() {}
  open() {
    this.readyState = 1
    this.onopen?.()
  }
  drop(code = 1006) {
    this.readyState = 3
    this.onclose?.({ code })
  }
  reply(id: number, ok: unknown) {
    this.onmessage?.({ data: JSON.stringify({ t: 'reply', id, ok }) })
  }
}

const fakeDocument = Object.assign(new EventTarget(), { visibilityState: 'visible' })
Object.assign(globalThis, { WebSocket: FakeSocket, location: { href: 'http://hub/' }, window: new EventTarget(), document: fakeDocument })
const { Conn, CALL_PROBE_MS, CONNECT_TIMEOUT_MS, HEARTBEAT_MS, PROBE_TIMEOUT_MS } = await import('../src/lib/conn.ts')

const latest = () => FakeSocket.all[FakeSocket.all.length - 1]
const bodies = (s: FakeSocket) => s.sent.map((m) => JSON.parse(m) as { id: number; op: string; client_id?: string })

test('a send made while the connection drops goes once, with its id, after the reconnect', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  let failed: Error | undefined
  const sending = conn.call({ op: 'send', thread: 't', input: [], queue: false, client_id: 'c1' } as never)
  sending.catch((e) => (failed = e))
  latest().drop()
  mock.timers.tick(500)
  latest().drop()
  mock.timers.tick(1000)
  await Promise.resolve()
  assert.equal(failed, undefined, 'the send was given up while it still went out later')
  latest().open()
  const sent = bodies(latest())
  assert.deepEqual(
    sent.map((b) => b.client_id),
    ['c1'],
  )
  latest().reply(sent[0].id, { queued: false })
  assert.deepEqual(await sending, { queued: false })
  conn.close()
  mock.timers.reset()
})

test('a send in flight when the connection drops is sent again with the same id; other calls fail', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  const sending = conn.call({ op: 'send', thread: 't', input: [], queue: false, client_id: 'c2' } as never)
  const stopping = conn.call({ op: 'interrupt', thread: 't' } as never)
  await assert.rejects(
    (async () => {
      latest().drop()
      await stopping
    })(),
    /Lost the connection/,
  )
  mock.timers.tick(500)
  latest().open()
  const again = bodies(latest())
  assert.deepEqual(
    again.map((b) => [b.op, b.client_id]),
    [['send', 'c2']],
  )
  latest().reply(again[0].id, { queued: true })
  assert.deepEqual(await sending, { queued: true })
  conn.close()
  mock.timers.reset()
})

test('onState reports connection transitions without firing synchronously during construction', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const seen: string[] = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
    undefined,
    (s) => seen.push(`${conn.state()}:${s}`),
  )
  assert.deepEqual(seen, [])
  latest().open()
  latest().drop()
  mock.timers.tick(500)
  latest().open()
  assert.deepEqual(seen, ['open:open', 'closed:closed', 'connecting:connecting', 'open:open'])
  conn.close()
  mock.timers.reset()
})

test('a close saying the session was signed out stops reconnecting and fails what was waiting', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  let signedOut = 0
  let refused = 0
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
    () => refused++,
    undefined,
    () => signedOut++,
  )
  latest().open()
  const waiting = conn.call({ op: 'sessions' })
  latest().drop(4401)
  await assert.rejects(waiting)
  mock.timers.tick(60_000)
  assert.equal(FakeSocket.all.length, 1)
  assert.equal(signedOut, 1)
  assert.equal(refused, 0)
  assert.equal(conn.state(), 'closed')
  mock.timers.reset()
})

test('a call on a half-open socket fails within seconds and a fresh socket opens at once', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  const dead = latest()
  const settling = conn.call({ op: 'update_thread', thread: 't', settled: true } as never)
  let failed: Error | undefined
  settling.catch((e) => (failed = e))
  mock.timers.tick(CALL_PROBE_MS)
  assert.deepEqual(
    bodies(dead).map((b) => b.op),
    ['update_thread', 'ping'],
  )
  mock.timers.tick(PROBE_TIMEOUT_MS)
  await Promise.resolve()
  assert.match(String(failed), /Lost the connection/)
  assert.equal(FakeSocket.all.length, 2)
  assert.equal(conn.state(), 'connecting')
  dead.reply(bodies(dead)[0].id, null)
  latest().open()
  assert.equal(conn.state(), 'open')
  conn.close()
  mock.timers.reset()
})

test('an idle connection is pinged and replaced when the ping goes unanswered', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  mock.timers.tick(HEARTBEAT_MS)
  const first = bodies(latest()).find((b) => b.op === 'ping')!
  assert.ok(first)
  latest().reply(first.id, null)
  mock.timers.tick(PROBE_TIMEOUT_MS)
  assert.equal(FakeSocket.all.length, 1)
  mock.timers.tick(HEARTBEAT_MS)
  mock.timers.tick(PROBE_TIMEOUT_MS)
  assert.equal(FakeSocket.all.length, 2)
  conn.close()
  mock.timers.reset()
})

test("a hub that doesn't know ping still counts as alive when it answers with an error", () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  conn.probe()
  const ping = bodies(latest()).find((b) => b.op === 'ping')!
  latest().onmessage?.({ data: JSON.stringify({ t: 'reply', id: ping.id, err: "the hub couldn't read that request" }) })
  mock.timers.tick(PROBE_TIMEOUT_MS * 2)
  assert.equal(FakeSocket.all.length, 1)
  assert.equal(conn.state(), 'open')
  conn.close()
  mock.timers.reset()
})

test('a connection attempt that never opens is abandoned and retried', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  mock.timers.tick(CONNECT_TIMEOUT_MS)
  assert.equal(FakeSocket.all.length, 2)
  latest().open()
  assert.equal(conn.state(), 'open')
  conn.close()
  mock.timers.reset()
})

test('coming back online reconnects at once instead of waiting out the backoff', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  for (let i = 0; i < 5; i++) {
    latest().drop()
    mock.timers.tick(400 * 2 ** i)
  }
  latest().drop()
  const before = FakeSocket.all.length
  window.dispatchEvent(new Event('online'))
  assert.equal(FakeSocket.all.length, before + 1)
  latest().open()
  fakeDocument.dispatchEvent(new Event('visibilitychange'))
  window.dispatchEvent(new Event('focus'))
  assert.equal(bodies(latest()).filter((b) => b.op === 'ping').length, 1)
  conn.close()
  mock.timers.reset()
})
