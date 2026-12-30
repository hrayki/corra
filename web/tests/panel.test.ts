import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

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
    const before = await page.evaluate(() => window.panelCalls.filter((c) => c.op === 'term_resize').length)
    await act()
    await page.waitForFunction((n) => window.panelCalls.filter((c) => c.op === 'term_resize').length > n, before)
  }
  try {
    await page.goto(`${base}tests/panel/index.html`)
    const side = page.locator('[data-ui="side-panel"]')
    const tab = (name: string) => side.getByRole('tab', { name })
    await opened(() => tab('Terminal').click())
    await tab('Files').click()
    await opened(() => tab('Terminal').click())
    assert.equal(await side.getByRole('button', { name: 'New terminal' }).count(), 0)

    const attaches = () => page.evaluate(() => window.panelCalls.filter((c) => c.op === 'term_attach').length)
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
  const attaches = () => page.evaluate(() => window.panelCalls.filter((c) => c.op === 'term_attach').length)
  let list = () => {}
  listThemes = new Promise((done) => (list = done))
  try {
    await page.goto(`${base}tests/panel/index.html`)
    await page.locator('[data-ui="side-panel"]').getByRole('tab', { name: 'Terminal' }).click()
    await page.waitForFunction(() => window.panelCalls.some((c) => c.op === 'term_resize'))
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
  const resizes = () => page.evaluate(() => window.panelCalls.filter((c) => c.op === 'term_resize').length)
  const sent = () => page.evaluate(() => window.panelCalls.flatMap((c) => (c.op === 'term_input' ? [c.data] : [])).join(''))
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
    await page.waitForFunction((n) => window.panelCalls.filter((c) => c.op === 'term_resize').length > n, before)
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
