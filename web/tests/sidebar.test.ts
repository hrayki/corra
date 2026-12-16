import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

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
