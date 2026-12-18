import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const requests = path.join(web, 'src', 'ui', 'Requests.tsx')
const recordingTransport = path.join(web, 'tests', 'requests', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'requests'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'record-calls',
        enforce: 'pre',
        resolveId: (source, importer) => (source === '../lib/transport' && importer === requests ? recordingTransport : null),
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

async function withPage(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/requests/index.html`)
    await page.getByRole('button', { name: 'Deny' }).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

const sent = (page: Page) => page.evaluate(() => (window as unknown as { calls: { response: unknown }[] }).calls.map((c) => c.response))

async function scrollPane(page: Page, name: string, top: number) {
  await page.locator(`[data-pane="${name}"]`).evaluate(async (el, top) => {
    await new Promise<void>((resolve) => {
      el.addEventListener('scroll', () => resolve(), { once: true })
      el.scrollTop = top
    })
  }, top)
}

test('Enter with nothing focused allows once and Escape denies', async () => {
  await withPage(async (page) => {
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [{ type: 'allow', always: false }])
  })
  await withPage(async (page) => {
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  })
})

test('Enter on the focused Deny button denies', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Deny' }).focus()
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('Escape denies from a focused link while Enter leaves it to the link', () =>
  withPage(async (page) => {
    await page.getByRole('link', { name: 'Thread 1' }).focus()
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [])
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('Escape closes an open menu without denying, and the next Escape denies', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Thread actions' }).click()
    await page.getByRole('menu').waitFor()
    await page.keyboard.press('Escape')
    assert.equal(await page.getByRole('menu').count(), 0)
    assert.deepEqual(await sent(page), [])
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('Escape closes a context menu without denying', () =>
  withPage(async (page) => {
    await page.getByText('A reply in the thread').click({ button: 'right' })
    await page.getByRole('menu').waitFor()
    await page.keyboard.press('Escape')
    assert.equal(await page.getByRole('menu').count(), 0)
    assert.deepEqual(await sent(page), [])
  }))

test('a context menu stays open while another pane scrolls', () =>
  withPage(async (page) => {
    await page.getByText('A reply in the thread').click({ button: 'right' })
    await page.getByRole('menu').waitFor()
    await scrollPane(page, 'timeline', 120)
    assert.equal(await page.getByRole('menu').count(), 1)
  }))

test('a menu stays open while another pane scrolls', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Thread actions' }).click()
    await page.getByRole('menu').waitFor()
    await scrollPane(page, 'timeline', 120)
    assert.equal(await page.getByRole('menu').count(), 1)
  }))

test('a menu closes when the pane holding its button scrolls', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Thread actions' }).click()
    await page.getByRole('menu').waitFor()
    await scrollPane(page, 'sidebar', 120)
    assert.equal(await page.getByRole('menu').count(), 0)
  }))

test('a context menu closes when the pane holding it scrolls', () =>
  withPage(async (page) => {
    await page.getByText('A reply in the thread').click({ button: 'right' })
    await page.getByRole('menu').waitFor()
    await scrollPane(page, 'sidebar', 120)
    assert.equal(await page.getByRole('menu').count(), 0)
  }))
