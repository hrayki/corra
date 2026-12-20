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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'recovery'),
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

test('a turn whose saved conversation could not be resumed offers a fresh thread in the same project', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/recovery/index.html`)
    await page.getByText(/saved conversation was kept/).waitFor()
    await page.getByText('Something else went wrong').waitFor()
    const fresh = page.getByRole('button', { name: 'Start fresh thread' })
    assert.equal(await fresh.count(), 1)
    await fresh.click()
    await page.waitForFunction(() => location.hash === '#/new/My%20Project')
    assert.ok(await page.getByText(/saved conversation was kept/).isVisible())
    assert.ok(await page.getByText('message broken1').isVisible())
  } finally {
    await context.close()
  }
})
