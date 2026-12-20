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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'pictures'),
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

test('the image viewer fits the picture, closes on Escape and closes on a backdrop click', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/pictures/index.html`)
    await page.getByRole('button', { name: 'Open image' }).click()
    const dialog = page.getByRole('dialog', { name: 'Image' })
    await dialog.waitFor()
    const fit = await dialog.locator('img').evaluate((el) => {
      const r = el.getBoundingClientRect()
      return { top: r.top, left: r.left, right: r.right, bottom: r.bottom, ratio: r.width / r.height }
    })
    assert.ok(fit.top >= 0 && fit.left >= 0 && fit.right <= 800 && fit.bottom <= 600, JSON.stringify(fit))
    assert.ok(Math.abs(fit.ratio - 4 / 3) < 0.02, `the image ratio changed to ${fit.ratio}`)
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
    await page.getByRole('button', { name: 'Open image' }).click()
    await dialog.waitFor()
    await page.mouse.click(5, 5)
    await dialog.waitFor({ state: 'detached' })
  } finally {
    await context.close()
  }
})
