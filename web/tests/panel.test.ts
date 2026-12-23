import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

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

const focusLabel = (page: Page) => page.evaluate(() => document.activeElement?.getAttribute('aria-label'))

test('side panel tabs expose selection and switch with clicks and arrow keys', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/panel/index.html`)
    const side = page.locator('[data-ui="side-panel"]')
    await side.getByRole('tablist', { name: 'Side panel views' }).waitFor()
    const labels = await side.getByRole('tab').evaluateAll((els) => els.map((el) => el.getAttribute('aria-label')))
    assert.deepEqual(labels, ['Threads', 'Changes', 'Files', 'Terminal', 'Phone'])

    const threads = side.getByRole('tab', { name: 'Threads' })
    const changes = side.getByRole('tab', { name: 'Changes' })
    const files = side.getByRole('tab', { name: 'Files' })
    const phone = side.getByRole('tab', { name: 'Phone' })
    const view = side.getByRole('tabpanel')

    assert.equal(await threads.getAttribute('aria-selected'), 'true')
    assert.equal(await threads.getAttribute('tabindex'), '0')
    assert.equal(await changes.getAttribute('aria-selected'), 'false')
    assert.equal(await changes.getAttribute('tabindex'), '-1')
    assert.equal(await view.getAttribute('aria-labelledby'), 'side-panel-tab-threads')
    await view.locator('a[href="#/t/t2"]').waitFor()

    await threads.focus()
    await page.keyboard.press('ArrowRight')
    assert.equal(await focusLabel(page), 'Changes')
    assert.equal(await changes.getAttribute('aria-selected'), 'true')
    assert.equal(await changes.getAttribute('tabindex'), '0')
    assert.equal(await threads.getAttribute('tabindex'), '-1')
    assert.equal(await view.getAttribute('aria-labelledby'), 'side-panel-tab-diff')
    await side.getByRole('button', { name: 'Check for changes again' }).waitFor()

    await page.keyboard.press('ArrowLeft')
    assert.equal(await focusLabel(page), 'Threads')
    assert.equal(await threads.getAttribute('aria-selected'), 'true')
    assert.equal(await side.getByRole('button', { name: 'Check for changes again' }).count(), 0)

    await files.click()
    assert.equal(await files.getAttribute('aria-selected'), 'true')
    assert.equal(await view.getAttribute('aria-labelledby'), 'side-panel-tab-files')
    await view.getByText('README.md').waitFor()

    await page.keyboard.press('Home')
    assert.equal(await focusLabel(page), 'Threads')
    assert.equal(await threads.getAttribute('aria-selected'), 'true')
    await page.keyboard.press('End')
    assert.equal(await focusLabel(page), 'Phone')
    assert.equal(await phone.getAttribute('aria-selected'), 'true')
    await page.keyboard.press('ArrowRight')
    assert.equal(await focusLabel(page), 'Threads')
    assert.equal(await threads.getAttribute('aria-selected'), 'true')

    await threads.focus()
    await page.keyboard.press('Tab')
    assert.equal(await focusLabel(page), 'Close panel')
  } finally {
    await context.close()
  }
})

test('side panel header actions refresh, close, and fit a narrow panel', async () => {
  const context = await browser.newContext({ viewport: { width: 320, height: 640 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/panel/index.html`)
    const side = page.locator('[data-ui="side-panel"]')
    const changes = side.getByRole('tab', { name: 'Changes' })
    await changes.click()
    const refresh = side.getByRole('button', { name: 'Check for changes again' })
    const close = side.getByRole('button', { name: 'Close panel' })
    await refresh.waitFor()
    await side.getByText('src/app.ts').waitFor()

    const geometry = await side.evaluate((el) => {
      const host = el.getBoundingClientRect()
      const list = el.querySelector('[role="tablist"]')!.getBoundingClientRect()
      const active = el.querySelector('[role="tab"][aria-selected="true"]')!.getBoundingClientRect()
      const buttons = [...el.querySelectorAll('button[aria-label="Check for changes again"], button[aria-label="Close panel"]')].map(
        (b) => {
          const r = b.getBoundingClientRect()
          return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height }
        },
      )
      return {
        host: { left: host.left, right: host.right },
        list: { left: list.left, right: list.right, top: list.top, bottom: list.bottom },
        active: { left: active.left, right: active.right },
        buttons,
      }
    })
    assert.equal(geometry.buttons.length, 2)
    for (const b of geometry.buttons) {
      assert.ok(b.width >= 40 && b.height >= 40, `header action was ${b.width}x${b.height}`)
      assert.ok(b.left >= geometry.host.left && b.right <= geometry.host.right, 'header action clipped horizontally')
    }
    assert.ok(geometry.active.left >= geometry.list.left - 1 && geometry.active.right <= geometry.list.right + 1)
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true)

    const before = await page.evaluate(() => window.panelCalls.filter((c) => c.op === 'changes').length)
    await refresh.click()
    await page.waitForFunction((n) => window.panelCalls.filter((c) => c.op === 'changes').length > n, before)

    await close.click()
    await side.waitFor({ state: 'detached' })
  } finally {
    await context.close()
  }
})

test("a failed subagent's pane says it failed and why, even after it spoke", async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/panel/index.html?agent=col-1`)
    const side = page.locator('[data-ui="side-panel"]')
    await side.getByText('Looking at the diff').waitFor()
    await side.getByText(/Failed after 3s/).waitFor()
    assert.equal(await side.getByText('Child boom').count(), 1)
  } finally {
    await context.close()
  }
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
    await side.getByText('Terminal closed').waitFor()
    assert.equal(await side.getByText('that terminal has closed').count(), 0)
    await opened(() => side.getByRole('button', { name: 'New terminal' }).click())
    await side.getByText('Terminal closed').waitFor({ state: 'detached' })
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
