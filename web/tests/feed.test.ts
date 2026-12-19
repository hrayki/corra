import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'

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

test('unfolding a stubbed turn fetches its steps once and merges them in place', async () => {
  const page = await browser.newPage()
  const skeleton: StoredEvent[] = [
    turnStart(1, 't1'),
    {
      seq: 3,
      ts: 1003,
      kind: 'item_completed',
      turn: 't1',
      item: {
        id: 'tool-1',
        type: 'tool_call',
        name: 'Read',
        input: null,
        output: { text: '', is_error: false, images: [], deferred: true },
        status: 'completed',
      },
    },
    {
      seq: 4,
      ts: 1004,
      kind: 'item_completed',
      turn: 't1',
      item: { id: 'reason-1', type: 'reasoning', text: '' },
    },
    msgEv(5, 't1', 'm1', 'done'),
    { seq: 6, ts: 1006, kind: 'turn_completed', turn: 't1', outcome: 'completed' },
  ]
  const full: StoredEvent[] = [
    skeleton[0],
    {
      seq: 2,
      ts: 1002,
      kind: 'item_started',
      turn: 't1',
      item: { id: 'tool-1', type: 'tool_call', name: 'Read', input: { file_path: 'a.rs' }, status: 'running' },
    },
    {
      seq: 3,
      ts: 1003,
      kind: 'item_completed',
      turn: 't1',
      item: {
        id: 'tool-1',
        type: 'tool_call',
        name: 'Read',
        input: { file_path: 'a.rs' },
        output: { text: 'full body', is_error: false, images: [] },
        status: 'completed',
      },
    },
    {
      seq: 4,
      ts: 1004,
      kind: 'item_completed',
      turn: 't1',
      item: { id: 'reason-1', type: 'reasoning', text: 'because' },
    },
    skeleton[3],
    skeleton[4],
  ]
  let turnDetailCalls = 0

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'subscribe') {
        ws.send(JSON.stringify({ t: 'window', thread: 'th-turn', events: skeleton, from_seq: 1, earlier: false }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 6 } }))
      } else if (msg.op === 'turn_detail') {
        turnDetailCalls++
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: full }))
      }
    })
  })

  await page.goto(`${base}tests/feed/index.html`)
  const wsUrl = base.replace(/^http/, 'ws') + 'app'

  const result = await page.evaluate(async (url: string) => {
    const api = window.feedApi
    await api.connect(url)
    api.openThread('th-turn')
    for (let i = 0; i < 120 && !api.turnIncomplete('th-turn', 't1'); i++) {
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const wasIncomplete = api.turnIncomplete('th-turn', 't1')
    await Promise.all([api.loadTurnDetail('th-turn', 't1'), api.loadTurnDetail('th-turn', 't1')])
    await api.loadTurnDetail('th-turn', 't1')
    const events = api.eventsOf('th-turn')
    const tool = events.find((e) => e.seq === 3)
    api.closeThread('th-turn')
    api.disconnect()
    return {
      wasIncomplete,
      seqs: events.map((e) => e.seq),
      incompleteAfter: api.turnIncomplete('th-turn', 't1'),
      toolText: tool?.kind === 'item_completed' && tool.item.type === 'tool_call' ? tool.item.output?.text : null,
      toolInput: tool?.kind === 'item_completed' && tool.item.type === 'tool_call' ? tool.item.input : null,
    }
  }, wsUrl)

  assert.equal(result.wasIncomplete, true)
  assert.deepEqual(result.seqs, [1, 2, 3, 4, 5, 6])
  assert.equal(result.incompleteAfter, false)
  assert.equal(result.toolText, 'full body')
  assert.deepEqual(result.toolInput, { file_path: 'a.rs' })
  assert.equal(turnDetailCalls, 1)
  await page.close()
})
