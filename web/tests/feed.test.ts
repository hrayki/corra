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
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
})

function msgEv(seq: number, turn: string, id: string, text: string): StoredEvent {
  return {
    seq,
    ts: 1000 + seq,
    kind: 'item_completed',
    turn,
    item: { id, type: 'agent_message', text },
  }
}

function turnStart(seq: number, turn: string): StoredEvent {
  return {
    seq,
    ts: 1000 + seq,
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
  const subs: Array<{ id: number; after_seq: number; after_tag?: string }> = []

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string; after_seq?: number; after_tag?: string }
      if (msg.op === 'subscribe') {
        subs.push({ id: msg.id, after_seq: msg.after_seq ?? 0, after_tag: msg.after_tag })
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
    const expectedTag = api.eventTag(cached[cached.length - 1])
    api.closeThread('th-sub')
    api.disconnect()
    return { replaySeqs, subSeqs, expectedTag }
  }, JSON.stringify({ wsUrl, cached, windowEvs, live376 }))

  assert.deepEqual(result.replaySeqs, [200, 375, 376])
  assert.deepEqual(result.subSeqs, [200, 375, 376])
  assert.equal(subs.length, 1)
  assert.equal(subs[0].after_seq, 5)
  assert.equal(subs[0].after_tag, result.expectedTag)
  await page.close()
})

test('in-flight reset does not duplicate subscribe and pruneCachedThreads drops deleted threads', async () => {
  const page = await browser.newPage()
  const oldCached: StoredEvent[] = [turnStart(1, 't1'), msgEv(6, 't1', 'old-6', 'rewound')]
  const freshWindow: StoredEvent[] = [turnStart(1, 't1'), msgEv(6, 't2-new', 'new-6', 'fresh')]
  let subCount = 0

  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'subscribe') {
        subCount++
        ws.send(JSON.stringify({ t: 'reset', thread: 'keep-1' }))
        ws.send(JSON.stringify({ t: 'window', thread: 'keep-1', events: freshWindow, from_seq: 1, earlier: false }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: 6 } }))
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
    await api.saveCachedThread(scope, 'keep-1', oldCached, null)
    await api.saveCachedThread(scope, 'gone-2', oldCached, null)
    await api.saveCachedThread(scope, 'gone-3', oldCached, null)
    await api.pruneCachedThreads(scope, new Set(['keep-1']))
    const kept = await api.loadCachedThread(scope, 'keep-1')
    const gone2 = await api.loadCachedThread(scope, 'gone-2')
    const gone3 = await api.loadCachedThread(scope, 'gone-3')

    await api.connect(wsUrl)
    api.openThread('keep-1')
    for (let i = 0; i < 120; i++) {
      if (api.eventsOf('keep-1').some((e) => e.kind === 'item_completed' && e.item.id === 'new-6')) break
      await new Promise((r) => requestAnimationFrame(() => r(undefined)))
    }
    const finalItems = api.eventsOf('keep-1').map((e) => (e.kind === 'item_completed' ? e.item.id : e.kind))
    api.closeThread('keep-1')
    api.disconnect()
    return { kept: !!kept, gone2: !!gone2, gone3: !!gone3, finalItems }
  }, JSON.stringify({ wsUrl, oldCached }))

  assert.equal(result.kept, true)
  assert.equal(result.gone2, false)
  assert.equal(result.gone3, false)
  assert.equal(subCount, 1)
  assert.deepEqual(result.finalItems, ['turn_started', 'new-6'])
  await page.close()
})
