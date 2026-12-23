import { test, mock } from 'node:test'
import assert from 'node:assert/strict'
import { deflateSync } from 'node:zlib'

class FakeSocket {
  static all: FakeSocket[] = []
  static OPEN = 1
  readyState = 0
  url: string
  binaryType = 'blob'
  sent: string[] = []
  onopen?: () => void
  onclose?: (ev?: { code: number }) => void
  onmessage?: (ev: { data: string | ArrayBuffer }) => void
  constructor(url: string) {
    this.url = url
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
const {
  Conn,
  Withdrawn,
  CALL_PROBE_MS,
  CONNECT_TIMEOUT_MS,
  HEARTBEAT_MS,
  PROBE_TIMEOUT_MS,
  WAKE_PROBE_TIMEOUT_MS,
  deviceQuery,
  newUuidV7,
} = await import('../src/lib/conn.ts')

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

test('a message still waiting for the hub can be taken back; one that already went out cannot', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  const send = (client_id: string) => conn.call({ op: 'send', thread: 't', input: [], queue: false, client_id } as never)
  latest().open()
  const gone = send('gone')
  latest().drop()
  mock.timers.tick(500)
  const back = assert.rejects(send('back'), (e) => e instanceof Withdrawn && e.edit)
  const kept = send('kept')
  assert.deepEqual(conn.waiting(), ['back', 'kept'])
  assert.equal(conn.withdraw('gone', true), false)
  assert.equal(conn.withdraw('back', true), true)
  await back
  latest().open()
  assert.deepEqual(conn.waiting(), [])
  assert.equal(conn.withdraw('kept', true), false)
  const sent = bodies(latest()).filter((b) => b.op === 'send')
  assert.deepEqual(
    sent.map((b) => b.client_id),
    ['gone', 'kept'],
  )
  for (const b of sent) latest().reply(b.id, { queued: false })
  await Promise.all([gone, kept])
  assert.equal(conn.hasUnsent(), false)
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

test('the app tells the hub whether it is the desktop app and whether this is a phone or tablet', () => {
  const cases: [string, boolean, { userAgent: string; maxTouchPoints: number; userAgentData?: { mobile: boolean } }, string][] = [
    [
      'desktop app on a Mac',
      true,
      {
        userAgent:
          'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) corra-desktop/0.1.0 Chrome/140.0.7339.249 Electron/45.6.1 Safari/537.36',
        maxTouchPoints: 0,
        userAgentData: { mobile: false },
      },
      'client=desktop&mobile=0',
    ],
    [
      'Safari on a Mac',
      false,
      {
        userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15',
        maxTouchPoints: 0,
      },
      'client=web&mobile=0',
    ],
    [
      'Safari on an iPad, which says it is a Mac',
      false,
      {
        userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15',
        maxTouchPoints: 5,
      },
      'client=web&mobile=1',
    ],
    [
      'Safari on an iPhone',
      false,
      {
        userAgent:
          'Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1',
        maxTouchPoints: 5,
      },
      'client=web&mobile=1',
    ],
    [
      'Chrome on Android',
      false,
      {
        userAgent: 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
        maxTouchPoints: 5,
        userAgentData: { mobile: true },
      },
      'client=web&mobile=1',
    ],
    [
      'Edge on a Windows touch laptop',
      false,
      {
        userAgent:
          'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0',
        maxTouchPoints: 10,
        userAgentData: { mobile: false },
      },
      'client=web&mobile=0',
    ],
  ]
  for (const [name, isDesktop, nav, want] of cases) assert.equal(deviceQuery(isDesktop, nav), want, name)
})

test('first drop of an open socket reconnects immediately; a second immediate drop backs off', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  assert.equal(FakeSocket.all.length, 1)
  latest().drop()
  assert.equal(FakeSocket.all.length, 2)
  assert.equal(conn.state(), 'connecting')
  latest().open()
  latest().drop()
  assert.equal(FakeSocket.all.length, 2)
  mock.timers.tick(400)
  assert.equal(FakeSocket.all.length, 3)
  conn.close()
  mock.timers.reset()
})

test('incoming frames keep an in-flight call from triggering a false disconnect probe', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  const slow = conn.call({ op: 'find', thread: 't', query: 'abc' })
  const reqId = bodies(latest())[0].id
  mock.timers.tick(CALL_PROBE_MS - 100)
  latest().onmessage?.({ data: JSON.stringify({ t: 'working', thread: 't', agents: 1, commands: 0 }) })
  mock.timers.tick(200)
  assert.equal(bodies(latest()).filter((b) => b.op === 'ping').length, 0)
  mock.timers.tick(CALL_PROBE_MS)
  assert.equal(bodies(latest()).filter((b) => b.op === 'ping').length, 1)
  latest().reply(reqId, [])
  assert.deepEqual(await slow, [])
  conn.close()
  mock.timers.reset()
})

test('returning from a hidden tab uses the shorter wake probe timeout', () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  fakeDocument.visibilityState = 'hidden'
  fakeDocument.dispatchEvent(new Event('visibilitychange'))
  fakeDocument.visibilityState = 'visible'
  fakeDocument.dispatchEvent(new Event('visibilitychange'))
  assert.equal(bodies(latest()).filter((b) => b.op === 'ping').length, 1)
  mock.timers.tick(WAKE_PROBE_TIMEOUT_MS - 1)
  assert.equal(FakeSocket.all.length, 1)
  mock.timers.tick(1)
  assert.equal(FakeSocket.all.length, 2)
  conn.close()
  mock.timers.reset()
})

test('compressed binary frames inflate cleanly and preserve FIFO order with text frames', async () => {
  FakeSocket.all = []
  const received: string[] = []
  let done!: () => void
  const allReceived = new Promise<void>((r) => (done = r))
  const conn = new Conn(
    () => '/app',
    (m) => {
      if (m.t === 'sent') {
        received.push(`${m.thread}:${m.at}`)
        if (received.length === 3) done()
      }
    },
    () => {},
  )
  assert.match(latest().url, /[?&]enc=deflate(?:&|$)/)
  assert.equal(latest().binaryType, 'arraybuffer')
  latest().open()
  const buf = deflateSync(Buffer.from(JSON.stringify({ t: 'sent', thread: 'first', at: 1 })))
  const ab = buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength)
  latest().onmessage?.({ data: ab })
  latest().onmessage?.({ data: JSON.stringify({ t: 'sent', thread: 'second', at: 2 }) })
  latest().onmessage?.({ data: JSON.stringify({ t: 'sent', thread: 'third', at: 3 }) })
  await allReceived
  assert.deepEqual(received, ['first:1', 'second:2', 'third:3'])
  conn.close()
})

test('adaptive wake probe keeps a healthy slow-RTT socket alive across tab switches', () => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  mock.timers.tick(2_800)
  latest().open()
  for (let i = 0; i < 3; i++) {
    fakeDocument.visibilityState = 'hidden'
    fakeDocument.dispatchEvent(new Event('visibilitychange'))
    fakeDocument.visibilityState = 'visible'
    fakeDocument.dispatchEvent(new Event('visibilitychange'))
    const pings = bodies(latest()).filter((b) => b.op === 'ping')
    const ping = pings[pings.length - 1]
    mock.timers.tick(1_400)
    assert.equal(FakeSocket.all.length, 1)
    latest().reply(ping.id, null)
  }
  fakeDocument.visibilityState = 'hidden'
  fakeDocument.dispatchEvent(new Event('visibilitychange'))
  fakeDocument.visibilityState = 'visible'
  fakeDocument.dispatchEvent(new Event('visibilitychange'))
  mock.timers.tick(1_400)
  assert.equal(FakeSocket.all.length, 1)
  mock.timers.tick(2_800)
  assert.equal(FakeSocket.all.length, 2)
  conn.close()
  mock.timers.reset()
})

test('newUuidV7 produces time-ordered RFC 9562 v7 UUIDs', () => {
  const earlier = newUuidV7(1_700_000_000_000)
  const later = newUuidV7(1_700_000_001_000)
  const v7 = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
  assert.match(earlier, v7)
  assert.match(later, v7)
  assert.ok(earlier < later)
})

test('create_thread with a v7 client_id resends on reconnect and reports unsent while in flight', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const conn = new Conn(
    () => '/app',
    () => {},
    () => {},
  )
  latest().open()
  assert.equal(conn.hasUnsent(), false)
  const cid = newUuidV7()
  const created = conn.call({
    op: 'create_thread',
    project: 'p1',
    agent: 'claude',
    settings: {},
    input: [{ type: 'text', text: 'hello' }],
    client_id: cid,
  })
  assert.equal(conn.hasUnsent(), true)
  const firstSent = bodies(latest())[0]
  assert.equal(firstSent.op, 'create_thread')
  assert.equal(firstSent.client_id, cid)
  latest().drop()
  assert.equal(conn.hasUnsent(), true)
  assert.equal(FakeSocket.all.length, 2)
  latest().open()
  const resent = bodies(latest())[0]
  assert.equal(resent.op, 'create_thread')
  assert.equal(resent.client_id, cid)
  latest().reply(resent.id, { id: cid })
  const result = await created
  assert.equal((result as { id: string }).id, cid)
  assert.equal(conn.hasUnsent(), false)
  conn.close()
  mock.timers.reset()
})

test('a send left unanswered when the app switches connection goes out on the new one with the same id', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  FakeSocket.all = []
  const connect = () =>
    new Conn(
      () => '/app',
      () => {},
      () => {},
    )
  const old = connect()
  latest().open()
  const starting = old.call({ op: 'create_thread', project: 'p', input: [], client_id: 'c9' } as never)
  const listing = old.call({ op: 'list_env' } as never)
  const lost = assert.rejects(listing, /Lost the connection/)
  const next = connect()
  next.takeOver(old.close())
  assert.equal(old.hasUnsent(), false)
  assert.equal(next.hasUnsent(), true)
  await lost
  const socket = latest()
  socket.open()
  const sent = bodies(socket).filter((b) => b.op !== 'ping')
  assert.deepEqual(
    sent.map((b) => [b.op, b.client_id]),
    [['create_thread', 'c9']],
  )
  socket.reply(sent[0].id, { id: 'c9' })
  assert.deepEqual(await starting, { id: 'c9' })
  next.close()
  mock.timers.reset()
})
