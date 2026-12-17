import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'sidebar'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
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

test('opening a thread low in a scrolled sidebar keeps the sidebar where it was and the thread focused', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/index.html`)
    const nav = page.locator('nav')
    const last = nav.locator('a[href^="#/t/"]').last()
    await last.waitFor()
    await nav.evaluate((n) => (n.scrollTop = n.scrollHeight))
    const before = await nav.evaluate((n) => n.scrollTop)
    assert.ok(before > 0)
    const id = await last.getAttribute('href')
    await last.click()
    await nav.locator(`a[href="${id}"][aria-current="page"]`).waitFor()
    assert.equal(await nav.evaluate((n) => n.scrollTop), before)
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('href')), id)
  } finally {
    await context.close()
  }
})

const holdCtrl = (page: Page) =>
  page.evaluate(() =>
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Control', code: 'ControlLeft', ctrlKey: true, bubbles: true })),
  )

const loadProject = (page: Page) => page.evaluate(() => window.dispatchEvent(new Event('add-project')))

const numbered = (page: Page) =>
  page.locator('nav a[href^="#/t/"]').evaluateAll((links) =>
    links.flatMap((a) => {
      const num = a.querySelector('kbd')?.textContent?.trim()
      return num ? [{ href: a.getAttribute('href'), num }] : []
    }),
  )

async function sidebarWithLoadedProject(page: Page) {
  await page.goto(`${base}tests/sidebar/index.html`)
  await page.locator('a[href="#/t/603"]').waitFor()
  await loadProject(page)
  await holdCtrl(page)
  await page.locator('a[href="#/t/703"] kbd').waitFor()
}

test('holding Ctrl numbers the threads 1 to 9 across the whole sidebar after another project loads', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await sidebarWithLoadedProject(page)
    const rows = await numbered(page)
    assert.deepEqual(
      rows.map((r) => r.href),
      ['#/t/703', '#/t/702', '#/t/701', '#/t/603', '#/t/602', '#/t/601', '#/t/503', '#/t/502', '#/t/501'],
    )
    assert.deepEqual(
      rows.map((r) => r.num),
      ['1', '2', '3', '4', '5', '6', '7', '8', '9'],
    )
  } finally {
    await context.close()
  }
})

test('the Ctrl+N shortcut opens the thread whose row shows N after another project loads', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await sidebarWithLoadedProject(page)
    const byNum = new Map((await numbered(page)).map((r) => [r.num, r.href]))
    for (let n = 1; n <= 9; n++) {
      const href = byNum.get(String(n))
      assert.ok(href, `no row shows ${n}`)
      const got = await page.evaluate((code) => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: code.slice(-1), code, ctrlKey: true, shiftKey: true, bubbles: true }))
        return location.hash
      }, `Digit${n}`)
      assert.equal(got, href, `Ctrl+N for ${n}`)
    }
  } finally {
    await context.close()
  }
})
