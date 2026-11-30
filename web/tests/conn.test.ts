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

Object.assign(globalThis, { WebSocket: FakeSocket, location: { href: 'http://hub/' } })
const { Conn } = await import('../src/lib/conn.ts')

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
