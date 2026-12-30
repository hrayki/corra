import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'
import type { FoldBlock } from '../src/proto/FoldBlock.ts'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'feed'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'feed-test-asset',
        configureServer(s) {
          s.middlewares.use('/assets/feed-test-v1.css', (_req, res) => {
            res.setHeader('content-type', 'text/css')
            res.end('')
          })
        },
      },
    ],
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
})

function msgEv(seq: number, turn: string, id: string, text: string, ts = 1000 + seq): StoredEvent {
  return {
    seq,
    ts,
    kind: 'item_completed',
    turn,
    item: { id, type: 'agent_message', text },
  }
}

function turnStart(seq: number, turn: string, ts = 1000 + seq): StoredEvent {
  return {
    seq,
    ts,
    kind: 'turn_started',
    turn,
    input: [{ type: 'text', text: turn }],
    settings: {},
  }
}

test('events of a thread not opened yet never pass for its whole history', async () => {
  const page = await browser.newPage()
  const history = [turnStart(1, 't1'), msgEv(2, 't1', 'm2', 'copied'), turnStart(3, 't2'), msgEv(4, 't2', 'm4', 'live')]
  const after: number[] = []
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string; after_seq?: number }
      if (msg.op === 'subscribe') {
        after.push(msg.after_seq ?? 0)
        ws.send(JSON.stringify({ t: 'events', thread: 'th-fork', events: history.slice(msg.after_seq) }))
      }
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: msg.op === 'subscribe' ? { last_seq: 4 } : null }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const shown = await page.evaluate(
    async (payload: string) => {
      const { wsUrl, history } = JSON.parse(payload) as { wsUrl: string; history: StoredEvent[] }
      const api = window.feedApi
      await api.clearCache(api.cacheScope(''))
      api.receiveFeed({ t: 'events', thread: 'th-fork', events: history.slice(2) })
      await api.connect(wsUrl)
      api.openThread('th-fork')
      for (let i = 0; i < 120 && api.eventsOf('th-fork').length < 4; i++) await new Promise((r) => requestAnimationFrame(r))
      const seqs = api.eventsOf('th-fork').map((e) => e.seq)
      api.disconnect()
      return seqs
    },
    JSON.stringify({ wsUrl: base.replace(/^http/, 'ws') + 'app', history }),
  )
  assert.deepEqual(shown, [1, 2, 3, 4])
  assert.deepEqual(after, [0])
  await page.close()
})

test('a live event overtaking a window on a cached thread is kept in view and cache', async () => {
  const page = await browser.newPage()
  const cached: StoredEvent[] = [turnStart(1, 't1'), msgEv(5, 't1', 'old', 'cached')]
  const windowEvs: StoredEvent[] = [turnStart(200, 't9'), msgEv(375, 't9', 'm375', 'window')]
  const live376 = msgEv(376, 't9', 'm376', 'live-ahead')
  const subs: Array<{ id: number; after_seq: number; after_ts?: number }> = []

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string; after_seq?: number; after_ts?: number }
      if (msg.op === 'subscribe') {
        subs.push({ id: msg.id, after_seq: msg.after_seq ?? 0, after_ts: msg.after_ts })
        ws.send(JSON.stringify({ t: 'events', thread: 'th-sub', events: [live376] }))
        ws.send(JSON.stringify({ t: 'window', thread: 'th-sub', events: windowEvs, from_seq: 200, earlier: true }))
        ws.send(JSON.stringify({ t: 'events', thread: 'th-sub', events: [live376] }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 376 } }))
      }
    })
  })

  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'

  const result = await page.evaluate(async (payload: string) => {
    const { wsUrl, cached, windowEvs, live376 } = JSON.parse(payload) as {
      wsUrl: string
      cached: StoredEvent[]
      windowEvs: StoredEvent[]
      live376: StoredEvent
    }
    const api = window.feedApi
    const scope = api.cacheScope('')
    await api.clearCache(scope)

    await api.saveCachedThread(scope, 'th-replay', cached, null)
    api.receiveFeed({ t: 'window', thread: 'th-replay', events: cached, from_seq: 1, earlier: false })
    api.receiveFeed({ t: 'events', thread: 'th-replay', events: [live376] })
    api.receiveFeed({ t: 'window', thread: 'th-replay', events: windowEvs, from_seq: 200, earlier: true })
    const replaySeqs = api.eventsOf('th-replay').map((e) => e.seq)

    await api.saveCachedThread(scope, 'th-sub', cached, null)
    await api.connect(wsUrl)
    api.openThread('th-sub')
    for (let i = 0; i < 120; i++) {
      if (api.eventsOf('th-sub').some((e) => e.seq === 376)) break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const subSeqs = api.eventsOf('th-sub').map((e) => e.seq)
    api.closeThread('th-sub')
    api.disconnect()
    return { replaySeqs, subSeqs }
  }, JSON.stringify({ wsUrl, cached, windowEvs, live376 }))

  assert.deepEqual(result.replaySeqs, [200, 375, 376])
  assert.deepEqual(result.subSeqs, [200, 375, 376])
  assert.equal(subs.length, 1)
  assert.equal(subs[0].after_seq, 5)
  assert.equal(subs[0].after_ts, cached[cached.length - 1].ts)
  await page.close()
})

test('a reset arriving between catch-up events and subscribe reply resubscribes for the full new history', async () => {
  const page = await browser.newPage()
  const oldCached: StoredEvent[] = [turnStart(1, 't1', 100), msgEv(2, 't1', 'm1', 'kept', 101), msgEv(3, 't2', 'm-old', 'old', 200)]
  const catchUpOld: StoredEvent[] = [msgEv(4, 't2', 'm-old-2', 'old-2', 201)]
  const fullNew: StoredEvent[] = [
    turnStart(1, 't1', 100),
    msgEv(2, 't1', 'm1', 'kept', 101),
    turnStart(3, 't2-new', 500),
    msgEv(4, 't2-new', 'm-new', 'fresh-after-rewind', 501),
  ]
  const subs: Array<{ after_seq: number; after_ts?: number }> = []

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string; after_seq?: number; after_ts?: number }
      if (msg.op !== 'subscribe') return
      subs.push({ after_seq: msg.after_seq ?? 0, after_ts: msg.after_ts })
      if (subs.length === 1) {
        ws.send(JSON.stringify({ t: 'events', thread: 'rw-1', events: catchUpOld }))
        ws.send(JSON.stringify({ t: 'reset', thread: 'rw-1' }))
        ws.send(JSON.stringify({ t: 'events', thread: 'rw-1', events: [fullNew[3]] }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 4 } }))
      } else {
        ws.send(JSON.stringify({ t: 'window', thread: 'rw-1', events: fullNew, from_seq: 1, earlier: false }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 4 } }))
      }
    })
  })

  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'

  const result = await page.evaluate(async (payload: string) => {
    const { wsUrl, oldCached } = JSON.parse(payload) as { wsUrl: string; oldCached: StoredEvent[] }
    const api = window.feedApi
    const scope = api.cacheScope('')
    await api.clearCache(scope)
    await api.saveCachedThread(scope, 'rw-1', oldCached, null)
    await api.saveCachedThread(scope, 'gone-2', oldCached, null)
    await api.pruneCachedThreads(scope, new Set(['rw-1']))
    const kept = await api.loadCachedThread(scope, 'rw-1')
    const gone2 = await api.loadCachedThread(scope, 'gone-2')

    await api.connect(wsUrl)
    api.openThread('rw-1')
    for (let i = 0; i < 120; i++) {
      if (api.eventsOf('rw-1').length === 4 && api.eventsOf('rw-1')[3].kind === 'item_completed') break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const seqs = api.eventsOf('rw-1').map((e) => e.seq)
    const items = api.eventsOf('rw-1').map((e) => (e.kind === 'item_completed' ? e.item.id : e.kind))
    api.closeThread('rw-1')
    api.disconnect()
    return { kept: !!kept, gone2: !!gone2, seqs, items }
  }, JSON.stringify({ wsUrl, oldCached }))

  assert.equal(result.kept, true)
  assert.equal(result.gone2, false)
  assert.equal(subs.length, 2)
  assert.equal(subs[0].after_seq, 3)
  assert.equal(subs[1].after_seq, 0)
  assert.deepEqual(result.seqs, [1, 2, 3, 4])
  assert.deepEqual(result.items, ['turn_started', 'm1', 'turn_started', 'm-new'])
  await page.close()
})

test('a deferred build update reloads once unsent calls and pending messages settle and respects the 30 s guard', async () => {
  const page = await browser.newPage()
  const replies: Array<() => void> = []

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'send') {
        replies.push(() => ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { queued: false } })))
      }
    })
  })

  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'

  const pendingId = await page.evaluate(async (url: string) => {
    const api = window.feedApi
    api.clearReloadedAt()
    await api.connect(url)
    const pid = api.addPending('th-1', [{ type: 'text', text: 'hi' }], false, 'cid-1')
    void api.call({ op: 'send', thread: 'th-1', input: [{ type: 'text', text: 'hi' }], queue: false, client_id: 'cid-1' })
    api.checkBuild('/assets/feed-test-v2.css')
    await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    return { pid, canReload: api.canReloadForUpdate(), reloadedAt: api.reloadedAt() }
  }, wsUrl)

  assert.equal(pendingId.canReload, false)
  assert.equal(pendingId.reloadedAt, 0)
  assert.equal(replies.length, 1)
  replies.shift()!()

  const afterCall = await page.evaluate(async () => {
    await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    return { canReload: window.feedApi.canReloadForUpdate(), reloadedAt: window.feedApi.reloadedAt() }
  })
  assert.equal(afterCall.canReload, false)
  assert.equal(afterCall.reloadedAt, 0)

  const reloaded = page.waitForEvent('load', { timeout: 10_000 })
  await page.evaluate((pid: number) => {
    window.feedApi.dropPending('th-1', pid)
  }, pendingId.pid)
  await reloaded

  const afterReload = await page.evaluate(async (url: string) => {
    const api = window.feedApi
    const stamped = api.reloadedAt()
    await api.connect(url)
    api.checkBuild('/assets/feed-test-v2.css')
    await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    return { stamped, stillSame: api.reloadedAt() === stamped }
  }, wsUrl)

  assert.ok(afterReload.stamped > 0)
  assert.equal(afterReload.stillSame, true)
  await page.close()
})

test('a cached folded window paints its fold and loads it again', async () => {
  const page = await browser.newPage()
  const turn = 't-cache-fold'
  const visible: StoredEvent[] = [
    turnStart(1, turn),
    {
      seq: 2,
      ts: 1002,
      kind: 'item_completed',
      turn,
      item: { id: `${turn}:input`, type: 'user_message', content: [{ type: 'text', text: 'fold' }] },
    },
    msgEv(5, turn, 'answer', 'Done.'),
    { seq: 6, ts: 1006, kind: 'turn_completed', turn, outcome: 'completed' },
  ]
  const hidden: StoredEvent[] = [
    {
      seq: 3,
      ts: 1003,
      kind: 'item_completed',
      turn,
      item: {
        id: 'a',
        type: 'tool_call',
        name: 'Bash',
        input: { command: 'ls' },
        output: { text: 'x', is_error: false },
        status: 'completed',
      },
    },
  ]
  const folds: FoldBlock[] = [{ turn, at: 0, steps: 1, tools: ['Read'], ranges: [{ from_seq: 3, to_seq: 3 }] }]
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id?: number; op: string; thread?: string; after_seq?: number; tail?: number }
      if (msg.op === 'subscribe') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 6 } }))
      } else if (msg.op === 'fold_events') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: hidden }))
      }
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'
  const result = await page.evaluate(
    async (payload: string) => {
      const { url, visible, folds } = JSON.parse(payload) as {
        url: string
        visible: StoredEvent[]
        folds: FoldBlock[]
      }
      const api = window.feedApi
      const scope = api.cacheScope('')
      await api.clearCache(scope)
      await api.saveCachedThread(scope, 'th-cache-fold', visible, null, folds)
      const cached = await api.loadCachedThread(scope, 'th-cache-fold')
      await api.connect(url)
      api.openThread('th-cache-fold')
      for (let i = 0; i < 120; i++) {
        if (api.hasView('th-cache-fold')) break
        await new Promise((r) => requestAnimationFrame(() => r(undefined)))
      }
      const before = api.entriesOf('th-cache-fold')
      await api.loadFold('th-cache-fold', folds[0])
      const after = api.eventsOf('th-cache-fold').map((e) => e.seq)
      api.closeThread('th-cache-fold')
      api.disconnect()
      return { folds: cached?.folds?.length ?? 0, before, after }
    },
    JSON.stringify({ url: wsUrl, visible, folds }),
  )
  assert.equal(result.folds, 1)
  assert.deepEqual(result.before, [
    ['fold', 1],
    ['item', 'answer'],
  ])
  assert.deepEqual(result.after, [1, 2, 3, 5, 6])
  await page.close()
})

test('pruning or clearing the cache of one hub leaves the other alone', async () => {
  const page = await browser.newPage()
  await page.goto(`${base}tests/feed/index.html`)
  const events = [turnStart(1, 't'), msgEv(2, 't', 'm', 'cached')]
  const kept = await page.evaluate(async (payload: string) => {
    const events = JSON.parse(payload) as StoredEvent[]
    const api = window.feedApi
    const [a, b] = ['https://a.example', 'https://b.example']
    for (const [hub, id] of [
      [a, 'one'],
      [a, 'two'],
      [b, 'one'],
    ])
      await api.saveCachedThread(hub, id, events, null)
    const cached = async () => {
      const all = await Promise.all([api.loadCachedThread(a, 'one'), api.loadCachedThread(a, 'two'), api.loadCachedThread(b, 'one')])
      return all.map((t) => !!t)
    }
    const before = await cached()
    await api.pruneCachedThreads(a, new Set(['two']))
    const pruned = await cached()
    await api.clearCache(a)
    return [before, pruned, await cached()]
  }, JSON.stringify(events))
  assert.deepEqual(kept, [
    [true, true, true],
    [false, true, true],
    [false, false, true],
  ])
  await page.close()
})

test('a thread dropped from memory loads again whole, and an open one is never dropped', async () => {
  const page = await browser.newPage()
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id?: number; op: string }
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: msg.op === 'subscribe' ? { last_seq: 0 } : {} }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const seen = await page.evaluate(
    async (payload: string) => {
      const { url, events } = JSON.parse(payload) as { url: string; events: StoredEvent[] }
      const api = window.feedApi
      const scope = api.cacheScope('')
      const frame = () => new Promise((r) => requestAnimationFrame(() => r(undefined)))
      await api.clearCache(scope)
      await api.saveCachedThread(scope, 'old', events, null)
      await api.connect(url)
      api.openThread('open')
      for (const id of ['open', 'old']) api.receiveFeed({ t: 'window', thread: id, events, from_seq: 1, earlier: false })
      for (let i = 0; i < 20; i++) {
        api.receiveFeed({ t: 'window', thread: `other-${i}`, events, from_seq: 1, earlier: false })
        api.openThread(`other-${i}`)
        api.closeThread(`other-${i}`)
      }
      await frame()
      const dropped = [api.eventsOf('old').length, api.eventsOf('open').length, api.hasView('open')]
      api.openThread('old')
      for (let i = 0; i < 120 && !(api.hasView('old') && api.eventsOf('old').length === 2); i++) await frame()
      return [dropped, api.eventsOf('old').map((e) => e.seq), api.hasView('old')]
    },
    JSON.stringify({ url: base.replace(/^http/, 'ws') + 'app', events: [turnStart(1, 't'), msgEv(2, 't', 'm', 'cached')] }),
  )
  assert.deepEqual(seen, [[0, 2, true], [1, 2], true])
  await page.close()
})

test('words an agent had not read come back to the app that pressed Stop, once per Stop', async () => {
  const page = await browser.newPage()
  await page.clock.install({ time: 10_000_000 })
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      const ok = msg.op === 'interrupt' ? { unsent: [] } : msg.op === 'subscribe' ? { last_seq: 1 } : null
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const back = (turn: string, seq: number): StoredEvent[] => [
    turnStart(seq, turn),
    { seq: seq + 1, ts: 1000, kind: 'unread', item: `${turn}:input` },
    { seq: seq + 2, ts: 1000, kind: 'turn_completed', turn, outcome: 'interrupted' },
  ]
  const restored = await page.evaluate(
    async ({ base, payload }) => {
      const { started, stopped } = JSON.parse(payload) as { started: StoredEvent[]; stopped: StoredEvent[][] }
      await window.feedApi.connect(`${base.replace('http', 'ws')}app`)
      window.feedApi.openThread('t1')
      window.feedApi.receiveFeed({ t: 'events', thread: 't1', events: started })
      while (!window.feedApi.eventsOf('t1').length) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
      const restored: unknown[] = []
      const receive = async (events: StoredEvent[]) => {
        window.feedApi.receiveFeed({ t: 'events', thread: 't1', events })
        const last = events.at(-1)!.seq
        while (window.feedApi.eventsOf('t1').at(-1)!.seq < last) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
        restored.push(window.feedApi.takeRestored('t1')?.parts ?? null)
      }
      await window.feedApi.stopThread('t1')
      await receive(stopped[0])
      await receive(stopped[1])
      await window.feedApi.stopThread('t1')
      await receive(stopped[2])
      return restored
    },
    {
      base,
      payload: JSON.stringify({
        started: [turnStart(1, 'running')],
        stopped: [back('mine', 2), back('elsewhere', 5), back('mine again', 8)],
      }),
    },
  )
  assert.deepEqual(restored, [[[{ type: 'text', text: 'mine' }]], null, [[{ type: 'text', text: 'mine again' }]]])
  await page.close()
})

test('a Stop names its turn, goes again when its answer was lost, and says when its words are back', async () => {
  const page = await browser.newPage()
  const asked: { op: string; turn?: string; stop?: string }[] = []
  const messages = [{ id: 'q1', at: 1, input: [{ type: 'text', text: 'later' }] }]
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string; turn?: string; stop?: string }
      if (msg.op === 'interrupt' || msg.op === 'took_back') asked.push({ op: msg.op, turn: msg.turn, stop: msg.stop })
      if (msg.op === 'interrupt' && asked.length === 1) {
        void ws.close()
        return
      }
      const given_back = [
        { stop: asked[0]?.stop ?? 'none', messages },
        { stop: 'of a closed app', messages: [{ ...messages[0], input: [{ type: 'text', text: 'left behind' }] }] },
      ]
      const subscribed = { last_seq: 1, ...(asked.length > 1 ? { given_back } : {}) }
      const ok = msg.op === 'interrupt' ? { unsent: messages } : msg.op === 'subscribe' ? subscribed : null
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const parts = await page.evaluate(
    async (payload) => {
      const { base, started } = JSON.parse(payload) as { base: string; started: StoredEvent[] }
      const api = window.feedApi
      await api.connect(`${base.replace('http', 'ws')}app`)
      api.openThread('t1')
      api.receiveFeed({ t: 'events', thread: 't1', events: started })
      while (!api.eventsOf('t1').length) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
      await api.stopThread('t1')
      const first = api.takeRestored('t1')?.parts
      api.closeThread('t1')
      api.openThread('t1')
      let second
      while (!(second = api.takeRestored('t1')?.parts)) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
      await api.call({ op: 'ping' })
      return [first, second]
    },
    JSON.stringify({ base, started: [turnStart(1, 'running')] }),
  )
  assert.deepEqual(parts, [[[{ type: 'text', text: 'later' }]], [[{ type: 'text', text: 'left behind' }]]])
  const { stop } = asked[0]
  assert.ok(stop)
  assert.deepEqual(asked.slice(0, 3), [
    { op: 'interrupt', turn: 'running', stop },
    { op: 'interrupt', turn: 'running', stop },
    { op: 'took_back', turn: undefined, stop },
  ])
  assert.deepEqual(new Set(asked.slice(3).map((a) => `${a.op} ${a.stop}`)), new Set([`took_back ${stop}`, 'took_back of a closed app']))
  await page.close()
})

test('Stop pressed twice stops once and gives the waiting words back once', async () => {
  const page = await browser.newPage()
  let interrupts = 0
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'interrupt') interrupts++
      const unsent = [{ id: 'q1', at: 1, input: [{ type: 'text', text: 'later' }] }]
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: msg.op === 'interrupt' ? { unsent } : { last_seq: 0 } }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const parts = await page.evaluate(async (base) => {
    const api = window.feedApi
    await api.connect(`${base.replace('http', 'ws')}app`)
    api.openThread('t1')
    await Promise.all([api.stopThread('t1'), api.stopThread('t1')])
    return api.takeRestored('t1')?.parts
  }, base)
  assert.deepEqual(parts, [[{ type: 'text', text: 'later' }]])
  assert.equal(interrupts, 1)
  await page.close()
})

test('a message taken back while its answer was lost with the connection returns to the composer', async () => {
  const page = await browser.newPage()
  let sends = 0
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'send' && ++sends === 1) {
        void ws.close()
        return
      }
      const ok = msg.op === 'send' ? { queued: false } : { last_seq: 0, sending: [] }
      ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok }))
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const parts = await page.evaluate(async (base) => {
    const api = window.feedApi
    await api.connect(`${base.replace('http', 'ws')}app`)
    api.openThread('t1')
    const input = [{ type: 'text' as const, text: 'go on' }]
    const id = api.addPending('t1', input, false, 'c1')
    const { queued } = await api.call({ op: 'send', thread: 't1', input, queue: false, client_id: 'c1' })
    api.settlePending('t1', id, queued)
    while (api.pendingOf('t1').length) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    return api.takeRestored('t1')?.parts
  }, base)
  assert.deepEqual(parts, [[{ type: 'text', text: 'go on' }]])
  await page.close()
})

test('an earlier page joins above what is there, with what its turns said later and the words being written', async () => {
  const page = await browser.newPage()
  const thread = 'th-earlier'
  const done = (seq: number, turn: string): StoredEvent => ({ seq, ts: 1000 + seq, kind: 'turn_completed', turn, outcome: 'completed' })
  const older = [turnStart(1, 'one'), msgEv(2, 'one', 'a1', 'First'), done(3, 'one')]
  const newer = [
    turnStart(4, 'two'),
    msgEv(5, 'two', 'a2', 'Second'),
    msgEv(6, 'one', 'late', 'Said later'),
    done(7, 'two'),
    turnStart(8, 'three'),
  ]
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'subscribe') {
        ws.send(JSON.stringify({ t: 'window', thread, events: newer, from_seq: 4, earlier: true }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 8 } }))
      } else if (msg.op === 'earlier')
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { events: older, from_seq: 1, earlier: false } }))
    })
  })
  try {
    await page.goto(`${base}tests/feed/index.html`)
    const turns = await page.evaluate(
      async ({ url, thread }) => {
        const api = window.feedApi
        await api.connect(url)
        api.openThread(thread)
        while (!api.turnsOf(thread).length) await new Promise((r) => requestAnimationFrame(r))
        api.writes(thread, 'three', 'a3', 'Writing')
        await api.loadEarlier(thread)
        return api.turnsOf(thread)
      },
      { url: base.replace(/^http/, 'ws') + 'app', thread },
    )
    assert.deepEqual(turns, [
      ['one', ['First', 'Said later']],
      ['two', ['Second']],
      ['three', ['Writing']],
    ])
  } finally {
    await page.close()
  }
})
