import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'
import { answers, becomes, known, refusing, says, sent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'panel', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string
let listThemes: Promise<void> | undefined

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'panel'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? fakeTransport : null),
        configureServer: (vite) => {
          vite.middlewares.use('/themes', async (_, res) => {
            await listThemes
            res.setHeader('content-type', 'application/json').end('[]')
          })
        },
      },
    ],
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  try {
    browser = await chromium.launch()
  } catch (e) {
    throw new Error(`Playwright has no Chromium here: cd web && pnpm exec playwright install chromium\n${e}`)
  }
})

after(async () => {
  await browser?.close()
  await server?.close()
})

test('the terminal comes back after its panel closes, and once it ended a new one is offered instead of an error', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  const opened = async (act: () => Promise<unknown>) => {
    const before = await page.evaluate(() => window.heard.filter((c) => c.op === 'term_resize').length)
    await act()
    await page.waitForFunction((n) => window.heard.filter((c) => c.op === 'term_resize').length > n, before)
  }
  try {
    await page.goto(`${base}tests/panel/index.html`)
    const side = page.locator('[data-ui="side-panel"]')
    const tab = (name: string) => side.getByRole('tab', { name })
    await opened(() => tab('Terminal').click())
    assert.equal((await sent(page, 'term_open')).thread, 't1')
    await tab('Files').click()
    await opened(() => tab('Terminal').click())
    assert.equal(await side.getByRole('button', { name: 'New terminal' }).count(), 0)

    const attaches = () => page.evaluate(() => window.heard.filter((c) => c.op === 'term_attach').length)
    const before = await attaches()
    await page.evaluate(() => window.snapshotAgain())
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    assert.equal(await attaches(), before, 'news about the machine rebuilt the terminal someone types in')

    await page.evaluate(() => {
      window.machineIs('offline')
      window.endTerminals()
      window.machineIs('connected')
    })
    await opened(() => side.getByRole('button', { name: 'New terminal' }).click())
    await side.getByRole('button', { name: 'New terminal' }).waitFor({ state: 'detached' })
  } finally {
    await context.close()
  }
})

test('a fresh list of themes leaves the terminal someone types in alone', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  const attaches = () => page.evaluate(() => window.heard.filter((c) => c.op === 'term_attach').length)
  let list = () => {}
  listThemes = new Promise((done) => (list = done))
  try {
    await page.goto(`${base}tests/panel/index.html`)
    await page.locator('[data-ui="side-panel"]').getByRole('tab', { name: 'Terminal' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'term_resize'))
    assert.equal(await attaches(), 1)
    const listed = page.waitForResponse('**/themes').then((r) => r.finished())
    list()
    await listed
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    assert.equal(await attaches(), 1)
  } finally {
    list()
    listThemes = undefined
    await context.close()
  }
})

test('a terminal that comes back never takes the keys of someone typing elsewhere', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  const resizes = () => page.evaluate(() => window.heard.filter((c) => c.op === 'term_resize').length)
  const sent = () =>
    page.evaluate(() =>
      window.heard
        .filter((c) => c.op === 'term_input')
        .map((c) => c.data)
        .join(''),
    )
  try {
    await page.goto(`${base}tests/panel/index.html`)
    await page.locator('[data-ui="side-panel"]').getByRole('tab', { name: 'Terminal' }).click()
    await page.waitForFunction(() => document.activeElement?.closest('[data-ui="terminal-panel"]'))
    await page.keyboard.type('ls')
    assert.equal(await sent(), 'ls')

    await page.evaluate(() => {
      const draft = document.body.appendChild(document.createElement('textarea'))
      draft.focus()
    })
    const before = await resizes()
    await page.evaluate(() => {
      window.machineIs('offline')
      window.machineIs('connected')
    })
    await page.waitForFunction((n) => window.heard.filter((c) => c.op === 'term_resize').length > n, before)
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    await page.keyboard.type('rm it')
    assert.equal(await page.locator('body > textarea').inputValue(), 'rm it')
    assert.equal(await sent(), 'ls')
  } finally {
    await context.close()
  }
})

test('a very long diff draws its first lines and the rest when asked, and copies whole', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, permissions: ['clipboard-read', 'clipboard-write'] })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/panel/index.html`)
    await page.getByRole('tab', { name: 'Changes' }).click()
    await page.getByRole('button', { name: /lock\.yaml/ }).click()
    assert.equal((await sent(page, 'git')).args.at(-1), 'lock.yaml')
    const lines = page.locator('[data-line]')
    const more = page.getByRole('button', { name: /^Show more/ })
    await more.waitFor()
    assert.equal(await lines.count(), 500)
    assert.match(await more.innerText(), /1,200 lines left/)
    await page.evaluate(() => window.copyFrom('[data-line]'))
    await page.waitForFunction(async () => (await navigator.clipboard.readText()).includes('+line 1700'))
    const first = await lines.first().elementHandle()
    await more.click()
    assert.equal(await lines.count(), 1500)
    assert.equal(await first!.evaluate((el) => el.isConnected), true, 'the lines already shown were drawn again')
    await more.click()
    assert.equal(await lines.count(), 1700)
    assert.equal(await more.count(), 0)
  } finally {
    await context.close()
  }
})

async function onPanel(run: (page: Page) => Promise<void>) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } })
  try {
    await page.goto(`${base}tests/panel/index.html`)
    await page.locator('[data-ui="side-panel"]').waitFor()
    await run(page)
  } finally {
    await page.close()
  }
}

test('the threads a thread started show what each answered last', () =>
  onPanel(async (page) => {
    const root = await known(page, 'thread', 't1')
    await answers(page, 'last_replies', [{ thread: 't2', seq: 4, text: 'The shelves are sorted.' }])
    await says(page, {
      t: 'thread',
      thread: { ...root, id: 't2', title: 'Sort', started_by: 't1', last_reply_seq: 4, seen_seq: 4, last_seq: 4 },
    })
    assert.deepEqual(await sent(page, 'last_replies'), { op: 'last_replies', threads: ['t2'] })
    await page.getByText('The shelves are sorted.').waitFor()
    await answers(page, 'last_replies', [{ thread: 't2', seq: 6, text: 'And labelled.' }])
    await becomes(page, 'thread', 't2', { last_reply_seq: 6 })
    await page.getByText('And labelled.').waitFor()
  }))

test('a subagent stops from its panel, and the button is back when the hub says no', () =>
  onPanel(async (page) => {
    const ran = (status: 'running' | 'completed'): StoredEvent[] => [
      { seq: 1, ts: 1000, kind: 'turn_started', turn: 'turn', input: [{ type: 'text', text: 'Look around' }], settings: {} },
      {
        seq: 2,
        ts: 2000,
        kind: status === 'running' ? 'item_started' : 'item_completed',
        turn: 'turn',
        item: {
          id: 'agent-1',
          type: 'tool_call',
          name: 'Agent',
          input: {},
          subagent: { description: 'Count the shelves', prompt: 'Count them', background: false },
          status,
        },
      },
    ]
    const feed = (events: StoredEvent[]) =>
      page.evaluate((m) => window.feed(JSON.parse(m)), JSON.stringify({ t: 'window', thread: 't1', events, from_seq: 1, earlier: false }))
    await feed(ran('running'))
    await page.evaluate(() => window.openPanel({ kind: 'agent', tool: 'agent-1' }))
    const stop = page.getByRole('button', { name: 'Stop', exact: true })
    await refusing(page, 'stop_agent', async (why) => {
      await stop.click()
      await page.getByText(why).waitFor()
      await stop.waitFor()
    })
    await stop.click()
    assert.deepEqual(await sent(page, 'stop_agent'), { op: 'stop_agent', thread: 't1', tool: 'agent-1' })
    await feed(ran('completed'))
    await page.getByRole('button', { name: /^Stop/ }).waitFor({ state: 'detached' })
  }))

test('a panel that needs a sleeping machine wakes it', () =>
  onPanel(async (page) => {
    await becomes(page, 'project', 'p1', { provider: 'modal' })
    await becomes(page, 'machine', 'm1', { provider: 'modal', project: 'p1', status: 'asleep' })
    await page.getByRole('tab', { name: 'Changes' }).click()
    const wake = page.getByRole('button', { name: 'Wake machine' })
    await refusing(page, 'wake_project', async (why) => {
      await wake.click()
      await page.getByText(why).waitFor()
    })
    await wake.click()
    assert.deepEqual(await sent(page, 'wake_project'), { op: 'wake_project', project: 'p1' })
    await becomes(page, 'machine', 'm1', { status: 'connected' })
    await wake.waitFor({ state: 'detached' })
  }))
