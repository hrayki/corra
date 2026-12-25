import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium, devices } from 'playwright'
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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'sidebar-long'),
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

async function withSidebar(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/long.html`)
    await page.locator('nav a[href="#/t/aaaa"]').waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

const rows = (page: Page) => page.locator('nav a[data-ui="thread-row"]')

const fire = (page: Page, event: string, id: string) =>
  page.evaluate(([name, thread]) => window.dispatchEvent(new CustomEvent(name, { detail: thread })), [event, id])

const boxIn = (page: Page, selector: string) =>
  page.locator(selector).evaluate((el) => {
    const scroller = el.closest('.overflow-y-auto')
    if (!scroller) throw new Error('row is outside a scrolling list')
    const r = el.getBoundingClientRect()
    const s = scroller.getBoundingClientRect()
    return { top: r.top - s.top, bottom: r.bottom - s.top, height: s.height }
  })

test('a nested list with 100 threads renders only around the viewport and collapses cleanly', () =>
  withSidebar(async (page) => {
    assert.ok((await rows(page).count()) < 30)
    await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
    await page.locator('nav a[href="#/t/c001"]').waitFor()
    assert.ok((await rows(page).count()) < 40)
    assert.equal(await page.locator('nav a[href="#/t/c100"]').count(), 0)
    await page.locator('nav').evaluate((nav) => {
      nav.scrollTop = 3700
      nav.dispatchEvent(new Event('scroll'))
    })
    await page.locator('nav a[href="#/t/c100"]').waitFor()
    const bottom = await boxIn(page, 'nav a[href="#/t/c100"]')
    assert.ok(bottom.top >= 0 && bottom.bottom <= bottom.height)
    assert.equal(await page.locator('nav a[href="#/t/c001"]').count(), 0)
    await page.locator('nav').evaluate((nav) => {
      nav.scrollTop = 0
      nav.dispatchEvent(new Event('scroll'))
    })
    await page.locator('nav button[aria-label="Hide 100 threads under this one"]').click()
    await page.locator('nav a[href="#/t/c001"]').waitFor({ state: 'detached' })
    assert.ok((await rows(page).count()) < 30)
  }))

test('the open thread scrolls out of view like any other', () =>
  withSidebar(async (page) => {
    await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
    await page.evaluate(() => {
      location.hash = '#/t/c080'
    })
    await page.locator('nav a[href="#/t/c080"][aria-current="page"]').waitFor()
    for (const to of [0, 1_000_000]) {
      const [asked, stayed] = await page.locator('nav').evaluate(async (nav, top) => {
        nav.scrollTop = top
        const asked = nav.scrollTop
        for (let i = 0; i < 3; i++) await new Promise(requestAnimationFrame)
        return [asked, nav.scrollTop]
      }, to)
      assert.equal(stayed, asked)
      if (!(await page.locator('nav a[href="#/t/c080"]').count())) continue
      const { top, bottom, height } = await boxIn(page, 'nav a[href="#/t/c080"]')
      assert.ok(bottom < 0 || top > height, `the open thread is still in view at ${asked}`)
    }
  }))

test('a thread that waits for you says so on a long sidebar, and Find reaches one that is out of view', () =>
  withSidebar(async (page) => {
    const row = page.locator('nav a[href="#/t/d001"]')
    await row.waitFor()
    assert.equal(await row.locator('[data-status="waiting"]').count(), 0)
    await fire(page, 'wait-thread', 'd001')
    await row.locator('[data-status="waiting"]').waitFor()
    await fire(page, 'idle-thread', 'd001')
    await row.locator('[data-status="waiting"]').waitFor({ state: 'detached' })
    await page.locator('input[aria-label="Find a thread"]').fill('Other 42')
    await page.locator('nav a[href="#/t/d042"]').waitFor()
    assert.equal(await rows(page).count(), 1)
  }))

test('holding a thread on an iPhone opens its actions and letting go stays on the list', async () => {
  const context = await browser.newContext(devices['iPhone 14'])
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/long.html`)
    const row = page.locator('nav a[href="#/t/d001"]')
    const box = (await row.boundingBox())!
    const touch = await context.newCDPSession(page)
    const touchPoints = [{ x: box.x + 60, y: box.y + 15 }]
    await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints })
    await page.getByRole('menuitem', { name: 'Rename' }).waitFor()
    await page.evaluate(() =>
      window.addEventListener('touchend', (e) => document.body.setAttribute('data-let-go', String(e.defaultPrevented))),
    )
    await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await page.locator('body[data-let-go]').waitFor()
    assert.equal(await page.locator('body').getAttribute('data-let-go'), 'true', 'letting go would also open the thread')
    assert.equal(await page.getByRole('menuitem', { name: 'Rename' }).isVisible(), true)
    assert.equal(await page.evaluate(() => location.hash), '#/')
    await page.keyboard.press('Escape')
    await row.tap()
    assert.equal(await page.evaluate(() => location.hash), '#/t/d001')
  } finally {
    await context.close()
  }
})
