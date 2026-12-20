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

const waitScale = (page: Page, arg: { min?: number; want?: number }) =>
  page.waitForFunction((a) => {
    const el = document.querySelector('[role="dialog"] img')
    if (!el) return false
    const s = new DOMMatrix(getComputedStyle(el).transform).a
    return a.min !== undefined ? s >= a.min : Math.abs(s - (a.want ?? 0)) < 0.05
  }, arg)

const openViewer = async (page: Page) => {
  await page.goto(`${base}tests/pictures/index.html`)
  await page.getByRole('button', { name: 'Open image' }).click()
  const dialog = page.getByRole('dialog', { name: 'Image' })
  await dialog.waitFor()
  return dialog
}

test('the image viewer fits the picture, closes on Escape and closes on a backdrop click', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    const fit = await dialog.locator('img').evaluate((el) => {
      const r = el.getBoundingClientRect()
      return { top: r.top, left: r.left, right: r.right, bottom: r.bottom, ratio: r.width / r.height }
    })
    assert.ok(fit.top >= 0 && fit.left >= 0 && fit.right <= 800 && fit.bottom <= 600, JSON.stringify(fit))
    assert.ok(Math.abs(fit.ratio - 4 / 3) < 0.02, `the image ratio changed to ${fit.ratio}`)
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Open image')
    await page.getByRole('button', { name: 'Open image' }).click()
    await dialog.waitFor()
    await page.mouse.click(5, 5)
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Open image')
  } finally {
    await context.close()
  }
})

test('double-click toggles zoom and dragging pans without closing or leaving the screen', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    await dialog.locator('img').dblclick()
    await waitScale(page, { want: 2 })
    const before = await dialog.locator('img').evaluate((el) => el.getBoundingClientRect().left)
    await page.mouse.move(400, 300)
    await page.mouse.down()
    await page.mouse.move(550, 380, { steps: 8 })
    await page.mouse.up()
    assert.equal(await dialog.count(), 1, 'dragging closed the viewer')
    const after = await dialog.locator('img').evaluate((el) => el.getBoundingClientRect().left)
    assert.ok(after > before + 80, `the image did not pan: ${before} -> ${after}`)
    await page.mouse.move(400, 300)
    await page.mouse.down()
    await page.mouse.move(3400, 3300, { steps: 10 })
    await page.mouse.up()
    assert.equal(await dialog.count(), 1, 'an extreme drag closed the viewer')
    const fit = await dialog.locator('img').evaluate((el) => {
      const r = el.getBoundingClientRect()
      return { cx: r.left + r.width / 2, cy: r.top + r.height / 2 }
    })
    assert.ok(fit.cx >= 0 && fit.cx <= 800 && fit.cy >= 0 && fit.cy <= 600, `the image centre left the screen: ${JSON.stringify(fit)}`)
    await dialog.locator('img').dblclick()
    await waitScale(page, { want: 1 })
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
  } finally {
    await context.close()
  }
})

test('zoom buttons, keyboard shortcuts and the wheel zoom, reset returns to fit, and clicking the fit image closes', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    await page.getByRole('button', { name: 'Zoom out' }).waitFor()
    assert.equal(await page.getByRole('button', { name: 'Zoom out' }).isDisabled(), true)
    await page.getByRole('button', { name: 'Zoom in' }).click()
    await waitScale(page, { min: 1.24 })
    assert.equal(await page.getByRole('button', { name: 'Reset zoom' }).textContent(), '125%')
    await page.keyboard.press('+')
    await waitScale(page, { min: 1.55 })
    await page.keyboard.press('-')
    await waitScale(page, { want: 1.25 })
    await page.keyboard.press('0')
    await waitScale(page, { want: 1 })
    await page.mouse.move(400, 300)
    await page.mouse.wheel(0, -600)
    await waitScale(page, { min: 1.8 })
    await page.getByRole('button', { name: 'Reset zoom' }).click()
    await waitScale(page, { want: 1 })
    await dialog.locator('img').click()
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Open image')
  } finally {
    await context.close()
  }
})

test('tab stays inside the viewer', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Close')
    for (let i = 0; i < 6; i++) {
      await page.keyboard.press('Tab')
      assert.ok(await page.evaluate(() => !!document.activeElement?.closest('[role="dialog"]')), 'tab moved focus out of the viewer')
    }
    for (let i = 0; i < 6; i++) {
      await page.keyboard.press('Shift+Tab')
      assert.ok(await page.evaluate(() => !!document.activeElement?.closest('[role="dialog"]')), 'shift+tab moved focus out of the viewer')
    }
    assert.equal(await dialog.count(), 1)
  } finally {
    await context.close()
  }
})
