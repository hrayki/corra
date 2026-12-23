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

test('a folded window loads its folded steps only when something needs them', async () => {
  const page = await browser.newPage()
  const turn = 't-fold'
  const visible: StoredEvent[] = [
    turnStart(1, turn),
    {
      seq: 2,
      ts: 1002,
      kind: 'item_completed',
      turn,
      item: { id: `${turn}:input`, type: 'user_message', content: [{ type: 'text', text: 'fold' }] },
    },
    msgEv(6, turn, 'answer', 'Done.'),
    { seq: 7, ts: 1007, kind: 'turn_completed', turn, outcome: 'completed' },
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
    {
      seq: 4,
      ts: 1004,
      kind: 'item_completed',
      turn,
      item: {
        id: 'b',
        type: 'tool_call',
        name: 'Read',
        input: { file_path: 'x' },
        output: { text: 'y', is_error: false },
        status: 'completed',
      },
    },
  ]
  const folds: FoldBlock[] = [{ turn, at: 0, steps: 2, ranges: [{ from_seq: 3, to_seq: 4 }] }]
  const fetched: Array<Array<{ from_seq: number; to_seq: number }>> = []

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id?: number; op: string; ranges?: Array<{ from_seq: number; to_seq: number }> }
      if (msg.op === 'subscribe') {
        ws.send(JSON.stringify({ t: 'window', thread: 'th-fold', events: visible, from_seq: 1, earlier: false, folds }))
        ws.send(JSON.stringify({ t: 'events', thread: 'th-fold', events: [] }))
        ws.send(JSON.stringify({ t: 'queue', thread: 'th-fold', items: [] }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 7 } }))
      } else if (msg.op === 'fold_events') {
        fetched.push(msg.ranges ?? [])
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: hidden }))
      }
    })
  })

  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'
  const result = await page.evaluate(async (url: string) => {
    const api = window.feedApi
    const scope = api.cacheScope('')
    await api.clearCache(scope)
    await api.connect(url)
    api.openThread('th-fold')
    for (let i = 0; i < 120; i++) {
      if (api.eventsOf('th-fold').length === 4 && api.hasView('th-fold')) break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const before = {
      seqs: api.eventsOf('th-fold').map((e) => e.seq),
      entries: api.entriesOf('th-fold'),
    }
    await api.loadFold('th-fold', { turn: 't-fold', at: 0, steps: 2, ranges: [{ from_seq: 3, to_seq: 4 }] })
    const after = {
      seqs: api.eventsOf('th-fold').map((e) => e.seq),
      entries: api.entriesOf('th-fold'),
    }
    api.closeThread('th-fold')
    api.disconnect()
    return { before, after }
  }, wsUrl)

  assert.deepEqual(result.before.seqs, [1, 2, 6, 7])
  assert.deepEqual(result.before.entries, [
    ['fold', 2],
    ['item', 'answer'],
  ])
  assert.deepEqual(result.after.seqs, [1, 2, 3, 4, 6, 7])
  assert.deepEqual(result.after.entries, [
    ['item', 'a'],
    ['item', 'b'],
    ['item', 'answer'],
  ])
  assert.deepEqual(fetched, [[{ from_seq: 3, to_seq: 4 }]])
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
  const folds: FoldBlock[] = [{ turn, at: 0, steps: 1, ranges: [{ from_seq: 3, to_seq: 3 }] }]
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

test('the cache keeps the newest 30 threads of each hub, and pruning or clearing one hub leaves the other', async () => {
  const page = await browser.newPage()
  await page.goto(`${base}tests/feed/index.html`)
  const result = await page.evaluate(async () => {
    const api = window.feedApi
    const a = 'https://a.example'
    const b = 'https://b.example'
    await api.clearCache(a)
    await api.clearCache(b)
    const events = (n: number): StoredEvent[] => [
      {
        seq: 1,
        ts: 1000 + n,
        kind: 'turn_started',
        turn: `t${n}`,
        input: [{ type: 'text', text: 'start' }],
        settings: {},
      },
      {
        seq: 2,
        ts: 1001 + n,
        kind: 'item_completed',
        turn: `t${n}`,
        item: { id: `m${n}`, type: 'agent_message', text: 'x'.repeat(500) },
      },
    ]
    for (let i = 0; i < 35; i++) await api.saveCachedThread(a, `th-${i}`, events(i), null)
    const evicted = await api.loadCachedThread(a, 'th-4')
    const keptOld = await api.loadCachedThread(a, 'th-5')
    const newest = await api.loadCachedThread(a, 'th-34')
    await api.saveCachedThread(b, 'th-0', events(0), null)
    const scoped = await api.loadCachedThread(b, 'th-0')
    const stillA = await api.loadCachedThread(a, 'th-34')
    await api.pruneCachedThreads(a, new Set(['th-34']))
    const pruned = await api.loadCachedThread(a, 'th-5')
    const kept = await api.loadCachedThread(a, 'th-34')
    await api.clearCache(b)
    const cleared = await api.loadCachedThread(b, 'th-0')
    const afterClear = await api.loadCachedThread(a, 'th-34')
    return {
      evicted: !!evicted,
      keptOld: !!keptOld,
      newest: !!newest,
      scoped: !!scoped,
      stillA: !!stillA,
      pruned: !!pruned,
      kept: !!kept,
      cleared: !!cleared,
      afterClear: !!afterClear,
    }
  })
  assert.equal(result.evicted, false)
  assert.equal(result.keptOld, true)
  assert.equal(result.newest, true)
  assert.equal(result.scoped, true)
  assert.equal(result.stillA, true)
  assert.equal(result.pruned, false)
  assert.equal(result.kept, true)
  assert.equal(result.cleared, false)
  assert.equal(result.afterClear, true)
  await page.close()
})

test('inactive thread history is bounded while active and folding threads stay and reload cleanly', async () => {
  const page = await browser.newPage()
  const hidden: StoredEvent[] = [
    {
      seq: 3,
      ts: 1103,
      kind: 'item_completed',
      turn: 'f',
      item: {
        id: 'hidden',
        type: 'tool_call',
        name: 'Bash',
        input: { command: 'ls' },
        output: { text: 'x', is_error: false },
        status: 'completed',
      },
    },
  ]
  const subs: Array<{ thread: string; after_seq: number; after_ts?: number }> = []
  let sendFold: (() => void) | undefined
  let seenFold: () => void = () => {}
  const foldReady = new Promise<void>((resolve) => {
    seenFold = resolve
  })
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id?: number; op: string; thread?: string; after_seq?: number; after_ts?: number }
      if (msg.op === 'subscribe') {
        subs.push({ thread: msg.thread ?? '', after_seq: msg.after_seq ?? 0, after_ts: msg.after_ts })
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 0 } }))
      } else if (msg.op === 'unsubscribe') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: {} }))
      } else if (msg.op === 'fold_events') {
        sendFold = () => ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: hidden }))
        seenFold()
      }
    })
  })
  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'
  await page.evaluate(async (url: string) => {
    const api = window.feedApi
    const scope = api.cacheScope('')
    await api.clearCache(scope)
    const oldEvents: StoredEvent[] = [
      {
        seq: 1,
        ts: 1001,
        kind: 'turn_started',
        turn: 'old',
        input: [{ type: 'text', text: 'old' }],
        settings: {},
      },
      {
        seq: 2,
        ts: 1002,
        kind: 'item_completed',
        turn: 'old',
        item: { id: 'old', type: 'agent_message', text: 'cached old' },
      },
    ]
    await api.saveCachedThread(scope, 'th-old', oldEvents, null)
    await api.connect(url)
    api.openThread('th-keep')
    api.receiveFeed({ t: 'window', thread: 'th-keep', events: oldEvents, from_seq: 1, earlier: false })
    api.receiveFeed({ t: 'window', thread: 'th-old', events: oldEvents, from_seq: 1, earlier: false })
    const foldEvents: StoredEvent[] = [
      {
        seq: 1,
        ts: 1101,
        kind: 'turn_started',
        turn: 'f',
        input: [{ type: 'text', text: 'fold' }],
        settings: {},
      },
      {
        seq: 2,
        ts: 1102,
        kind: 'item_completed',
        turn: 'f',
        item: { id: 'f:input', type: 'user_message', content: [{ type: 'text', text: 'fold' }] },
      },
      {
        seq: 4,
        ts: 1104,
        kind: 'item_completed',
        turn: 'f',
        item: { id: 'answer', type: 'agent_message', text: 'Done.' },
      },
      { seq: 5, ts: 1105, kind: 'turn_completed', turn: 'f', outcome: 'completed' },
    ]
    const folds: FoldBlock[] = [{ turn: 'f', at: 0, steps: 1, ranges: [{ from_seq: 3, to_seq: 3 }] }]
    api.receiveFeed({ t: 'window', thread: 'th-fold', events: foldEvents, from_seq: 1, earlier: false, folds })
    void api.loadFold('th-fold', folds[0])
  }, wsUrl)
  await foldReady
  const during = await page.evaluate(async () => {
    const api = window.feedApi
    for (let i = 0; i < 20; i++) {
      const id = `th-cycle-${i}`
      const events: StoredEvent[] = [
        {
          seq: 1,
          ts: 2000 + i,
          kind: 'turn_started',
          turn: `c${i}`,
          input: [{ type: 'text', text: id }],
          settings: {},
        },
        {
          seq: 2,
          ts: 3000 + i,
          kind: 'item_completed',
          turn: `c${i}`,
          item: { id: `m${i}`, type: 'agent_message', text: id },
        },
      ]
      api.receiveFeed({ t: 'window', thread: id, events, from_seq: 1, earlier: false })
      api.openThread(id)
      api.closeThread(id)
    }
    await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    return {
      oldEvents: api.eventsOf('th-old').length,
      oldView: api.hasView('th-old'),
      keepEvents: api.eventsOf('th-keep').length,
      keepView: api.hasView('th-keep'),
      foldEvents: api.eventsOf('th-fold').length,
      foldView: api.hasView('th-fold'),
      oldestCycleEvents: api.eventsOf('th-cycle-0').length,
      oldestCycleView: api.hasView('th-cycle-0'),
      newestCycleEvents: api.eventsOf('th-cycle-19').length,
      newestCycleView: api.hasView('th-cycle-19'),
    }
  })
  assert.equal(during.oldEvents, 0)
  assert.equal(during.oldView, false)
  assert.equal(during.keepEvents, 2)
  assert.equal(during.keepView, true)
  assert.equal(during.foldEvents, 4)
  assert.equal(during.foldView, true)
  assert.equal(during.oldestCycleEvents, 0)
  assert.equal(during.oldestCycleView, false)
  assert.equal(during.newestCycleEvents, 2)
  assert.equal(during.newestCycleView, true)
  sendFold!()
  const after = await page.evaluate(async () => {
    const api = window.feedApi
    for (let i = 0; i < 120; i++) {
      if (!api.entriesOf('th-fold').some(([type]) => type === 'fold')) break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const foldSeqs = api.eventsOf('th-fold').map((e) => e.seq)
    api.openThread('th-old')
    for (let i = 0; i < 120; i++) {
      if (api.hasView('th-old') && api.eventsOf('th-old').length === 2) break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    for (let i = 0; i < 3; i++) await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    const oldSeqs = api.eventsOf('th-old').map((e) => e.seq)
    const oldView = api.hasView('th-old')
    api.closeThread('th-old')
    api.closeThread('th-keep')
    api.disconnect()
    return { foldSeqs, oldSeqs, oldView }
  })
  assert.deepEqual(after.foldSeqs, [1, 2, 3, 4, 5])
  assert.deepEqual(after.oldSeqs, [1, 2])
  assert.equal(after.oldView, true)
  const oldSub = subs.filter((s) => s.thread === 'th-old').at(-1)
  assert.ok(oldSub)
  assert.equal(oldSub!.after_seq, 2)
  assert.equal(oldSub!.after_ts, 1002)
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
