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

test('a click zooms in where it lands, dragging pans, and the next click zooms back out, never closing', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    await page.mouse.click(300, 250)
    await waitScale(page, { want: 2.31 })
    const before = await dialog.locator('img').evaluate((el) => el.getBoundingClientRect().left)
    await page.mouse.move(400, 300)
    await page.mouse.down()
    await page.mouse.move(550, 380, { steps: 8 })
    await page.mouse.up()
    assert.equal(await dialog.count(), 1, 'dragging closed the viewer')
    await page.waitForFunction((x) => document.querySelector('[role="dialog"] img')!.getBoundingClientRect().left > x + 80, before)
    await page.mouse.move(400, 300)
    await page.mouse.down()
    await page.mouse.move(3400, 3300, { steps: 10 })
    await page.mouse.up()
    assert.equal(await dialog.count(), 1, 'an extreme drag closed the viewer')
    const fit = await dialog.locator('img').evaluate((el) => {
      const r = el.getBoundingClientRect()
      return { cx: r.left + r.width / 2, cy: r.top + r.height / 2 }
    })
    assert.ok(fit.cx >= -1 && fit.cx <= 801 && fit.cy >= -1 && fit.cy <= 601, `the image centre left the screen: ${JSON.stringify(fit)}`)
    await page.mouse.click(400, 300)
    await waitScale(page, { want: 1 })
    await page.mouse.dblclick(400, 300)
    await waitScale(page, { want: 2.31 })
    assert.equal(await dialog.count(), 1, 'a click on the picture closed the viewer')
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
  } finally {
    await context.close()
  }
})

test('zoom buttons, keyboard shortcuts and the wheel zoom, and reset returns to fit', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    await openViewer(page)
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
  } finally {
    await context.close()
  }
})

test('a click on a tall picture zooms until its text is actual size', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/pictures/index.html?tall`)
    await page.getByRole('button', { name: 'Open image' }).click()
    const picture = page.getByRole('dialog', { name: 'Image' }).locator('img')
    await page.waitForFunction(() => document.querySelector<HTMLImageElement>('[role="dialog"] img')?.naturalWidth)
    await picture.click()
    await page.waitForFunction(() => {
      const el = document.querySelector<HTMLImageElement>('[role="dialog"] img')!
      return Math.abs(el.getBoundingClientRect().width / el.naturalWidth - 1) < 0.02
    })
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

const shown = (page: Page) => page.locator('[role="dialog"] img').evaluate((el) => /fill%3D'(\w+)'/.exec((el as HTMLImageElement).src)?.[1])

test('the pictures around one open from it with buttons and arrow keys, and a lone picture has no buttons', async () => {
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  try {
    const dialog = await openViewer(page)
    assert.equal(await page.getByRole('button', { name: 'Next picture' }).count(), 0)
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
    await page.getByRole('button', { name: 'View green' }).click()
    await dialog.getByText('2 of 3').waitFor()
    assert.equal(await shown(page), 'green')
    await page.getByRole('button', { name: 'Zoom in' }).click()
    await page.getByRole('button', { name: 'Next picture' }).click()
    assert.equal(await shown(page), 'blue')
    await waitScale(page, { want: 1 })
    assert.equal(await page.getByRole('button', { name: 'Next picture' }).isDisabled(), true)
    await page.keyboard.press('ArrowRight')
    assert.equal(await shown(page), 'blue')
    await page.keyboard.press('ArrowLeft')
    await page.keyboard.press('ArrowLeft')
    assert.equal(await shown(page), 'red')
    assert.equal(await page.getByRole('button', { name: 'Previous picture' }).isDisabled(), true)
  } finally {
    await context.close()
  }
})

test('two fingers zoom around the spot between them, one finger pans or swipes to the next picture', async () => {
  const context = await browser.newContext({ viewport: { width: 400, height: 700 }, hasTouch: true, isMobile: true })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/pictures/index.html`)
    await page.getByRole('button', { name: 'View green' }).tap()
    const dialog = page.getByRole('dialog', { name: 'Image' })
    await dialog.waitFor()
    await page.waitForFunction(() => document.querySelector<HTMLImageElement>('[role="dialog"] img')?.offsetWidth === 368)
    const cdp = await context.newCDPSession(page)
    const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', ...points: [number, number][]) =>
      cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) })
    const under = (x: number, y: number) =>
      dialog.locator('img').evaluate(
        (el, [x, y]) => {
          const r = el.getBoundingClientRect()
          return [(x! - r.left) / r.width, (y! - r.top) / r.height]
        },
        [x, y],
      )
    const before = await under(150, 300)
    await touch('touchStart', [130, 300], [170, 300])
    await touch('touchMove', [90, 300], [210, 300])
    await waitScale(page, { want: 3 })
    const after = await under(150, 300)
    for (const i of [0, 1]) assert.ok(Math.abs(before[i]! - after[i]!) < 0.02, `the picture slid from ${before} to ${after}`)
    await touch('touchEnd')
    await touch('touchStart', [200, 300])
    await touch('touchMove', [260, 300])
    await touch('touchEnd')
    assert.equal(await shown(page), 'green')
    assert.equal(await dialog.count(), 1)
    await touch('touchStart', [100, 300], [300, 300])
    await touch('touchMove', [190, 300], [210, 300])
    await touch('touchEnd')
    await waitScale(page, { want: 1 })
    await touch('touchStart', [300, 300])
    await touch('touchMove', [150, 300])
    await touch('touchEnd')
    await dialog.getByText('3 of 3').waitFor()
    assert.equal(await shown(page), 'blue')
    await touch('touchStart', [300, 300])
    await touch('touchMove', [100, 300])
    await touch('touchEnd')
    assert.equal(await shown(page), 'blue')
    await waitScale(page, { want: 1 })
  } finally {
    await context.close()
  }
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
