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

test('back closes the picture and leaves the page under it, and closing it another way adds no extra step', async () => {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })
  const page = await context.newPage()
  const hash = () => page.evaluate(() => location.hash)
  const at = (want: string) => page.waitForFunction((want) => location.hash === want && history.state === null, want)
  const back = () => page.evaluate(() => history.back())
  try {
    await page.goto(`${base}tests/pictures/index.html#/t/a`)
    await page.evaluate(() => (location.hash = '#/t/b'))
    const dialog = page.getByRole('dialog', { name: 'Image' })
    const open = page.getByRole('button', { name: 'Open image' })
    await open.tap()
    await dialog.waitFor()
    await back()
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await hash(), '#/t/b')

    await open.tap()
    await dialog.waitFor()
    await page.evaluate(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      document.querySelector('button')!.click()
    })
    await dialog.waitFor()
    await page.waitForFunction(() => history.state === 'over')
    await dialog.getByRole('button', { name: 'Close' }).tap()
    await dialog.waitFor({ state: 'detached' })
    await at('#/t/b')
    await back()
    await at('#/t/a')

    await open.tap()
    await dialog.waitFor()
    await page.reload()
    await at('#/t/a')
    await open.tap()
    await dialog.waitFor()
    await page.evaluate(() => (location.hash = '#/t/c'))
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await hash(), '#/t/c')
  } finally {
    await context.close()
  }
})
