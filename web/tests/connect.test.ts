import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page, WebSocketRoute } from 'playwright'
import type { HubToApp } from '../src/proto/HubToApp.ts'
import type { Thread } from '../src/proto/Thread.ts'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'connect'),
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

const thread = (id: string, title: string): Thread => ({
  id,
  project: 'p1',
  title,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 1,
  updated_at: 1,
  nested: false,
})

const snapshot = (threads: Thread[], sent: Record<string, number>): HubToApp => ({
  t: 'snapshot',
  projects: [],
  deleted_projects: [],
  machines: [],
  threads,
  providers: [],
  picks: [],
  harnesses: [],
  logins: [],
  accounts: [],
  servers: [],
  choices: [],
  sent,
})

type Hub = { say: (m: HubToApp) => void; heard: (f: (call: { id: number; op: string }) => void) => void; goQuiet: () => void }

async function undrawnPage() {
  const undrawn = await chromium.launch({ args: ['--enable-begin-frame-control'] })
  const context = await undrawn.newContext()
  await context.newPage()
  const devtools = await undrawn.newBrowserCDPSession()
  const { targetInfos } = await devtools.send('Target.getTargets')
  const { browserContextId } = targetInfos.find((t) => t.type === 'page')!
  const [page] = await Promise.all([
    context.waitForEvent('page'),
    devtools.send('Target.createTarget', { url: 'about:blank', browserContextId, enableBeginFrameControl: true }),
  ])
  return page
}

async function connected(run: (page: Page, hub: Hub) => Promise<void>, open = () => browser.newPage()) {
  const page = await open()
  let socket!: WebSocketRoute
  let silent = false
  let onCall: (call: { id: number; op: string }) => void = () => {}
  await page.routeWebSocket(/\/app\?/, (ws) => {
    socket = ws
    ws.onMessage((text) => onCall(JSON.parse(String(text))))
    if (!silent) ws.send(JSON.stringify(snapshot([thread('t1', 'first')], { t1: 42 })))
  })
  try {
    await page.goto(`${base}tests/connect/index.html`)
    await page.waitForFunction(() => window.connection?.titles().length === 1, null, { polling: 50 })
    await run(page, { say: (m) => socket.send(JSON.stringify(m)), heard: (f) => (onCall = f), goQuiet: () => (silent = true) })
  } finally {
    await page.close()
    if (page.context().browser() !== browser) await page.context().browser()?.close()
  }
}

test('when messages were last sent comes with the snapshot', () =>
  connected(async (page) => {
    assert.equal(await page.evaluate(() => window.connection.sent('t1')), 42)
  }))

test('hundreds of messages arriving one by one redraw the lists a few times, not once each', () =>
  connected(async (page, hub) => {
    const before = await page.evaluate(() => window.connection.redraws())
    for (let i = 1; i <= 400; i++) hub.say({ t: 'thread', thread: thread('t1', `title ${i}`) })
    await page.waitForFunction(() => window.connection.titles()[0] === 'title 400')
    const redraws = (await page.evaluate(() => window.connection.redraws())) - before
    assert.ok(redraws < 200, `400 messages redrew the lists ${redraws} times`)
  }))

test('what the hub said before an answer is in place when the answer is', () =>
  connected(async (page, hub) => {
    hub.heard(({ id, op }) => {
      if (op !== 'mark_unread') return
      hub.say({ t: 'thread', thread: thread('t2', 'made just before') })
      hub.say({ t: 'reply', id })
    })
    assert.equal(await page.evaluate(() => window.connection.titleOnceAnswered('t2')), 'made just before')
  }))

test('a window nobody sees, which draws no frames, still takes what the hub says', () =>
  connected(async (page, hub) => {
    hub.say({ t: 'thread', thread: thread('t1', 'renamed while hidden') })
    await page.waitForFunction(() => window.connection.titles()[0] === 'renamed while hidden', null, { polling: 50 })
  }, undrawnPage))

test('after a reload the lists show as they last were, before the hub has said anything', () =>
  connected(async (page, hub) => {
    const cached = () => page.evaluate(() => window.connection.cachedTitles())
    hub.say({ t: 'thread', thread: thread('t1', 'renamed since') })
    while ((await cached())[0] !== 'renamed since') await page.evaluate(() => new Promise((r) => requestAnimationFrame(r)))
    hub.goQuiet()
    await page.reload()
    await page.waitForFunction(() => window.connection?.titles()[0] === 'renamed since')
    assert.equal(await page.evaluate(() => window.connection.sent('t1')), 42)
  }))
