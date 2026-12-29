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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'back'),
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

async function onPhone(url: string, run: (page: Page, back: () => Promise<void>, at: (want: string) => Promise<unknown>) => Promise<void>) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })
  const page = await context.newPage()
  const at = (want: string) => page.waitForFunction((want) => location.hash === want && history.state?.over === 0, want)
  try {
    await page.goto(base + url)
    await run(page, () => page.evaluate(() => history.back()), at)
  } finally {
    await context.close()
  }
}

test('back closes the picture and leaves the page under it, and closing it another way adds no extra step', () =>
  onPhone('tests/pictures/index.html#/t/a', async (page, back, at) => {
    await page.evaluate(() => (location.hash = '#/t/b'))
    const dialog = page.getByRole('dialog', { name: 'Image' })
    const open = page.getByRole('button', { name: 'Open image' })
    await open.tap()
    await dialog.waitFor()
    await back()
    await dialog.waitFor({ state: 'detached' })
    await at('#/t/b')

    await open.tap()
    await dialog.waitFor()
    await page.evaluate(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      document.querySelector('button')!.click()
    })
    await dialog.waitFor()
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
    await at('#/t/c')
    await back()
    await at('#/t/a')
  }))

test('a thread opened from outside goes back to the list, one open thing at a time', () =>
  onPhone('tests/header/index.html#/t/a', async (page, back, at) => {
    const panel = page.locator('[data-ui="side-panel"]')
    const menu = page.getByRole('menu')
    await page.locator('[aria-expanded][aria-label^="Changes"]:visible').tap()
    await panel.waitFor()
    await back()
    await panel.waitFor({ state: 'detached' })
    await at('#/t/a')

    await page.locator('[data-ui="composer"] [aria-haspopup="menu"]').first().tap()
    await menu.waitFor()
    await back()
    await menu.waitFor({ state: 'detached' })
    await at('#/t/a')
    await back()
    await at('#/')
  }))

test('the arrow back to the list leaves nothing to go back to', () =>
  onPhone('tests/header/index.html#/t/a', async (page, _back, at) => {
    await page.evaluate(() => (location.hash = '#/t/b'))
    await at('#/t/b')
    await page.locator('a[href="#/"]:visible').first().tap()
    await at('#/')
    assert.deepEqual(await page.evaluate(() => history.state.trail), [])
  }))

test('a page that rewrites its own link on arrival still goes back to the page before', () =>
  onPhone('tests/settings/index.html#/settings/threads', async (page, back, at) => {
    await page.getByRole('heading', { name: 'Threads', level: 1 }).waitFor()
    await page.evaluate(() => {
      const link = document.createElement('a')
      link.href = '#/settings/machines?pair='
      document.body.append(link)
      link.click()
    })
    await at('#/settings/machines')
    await back()
    await at('#/settings/threads')
  }))
