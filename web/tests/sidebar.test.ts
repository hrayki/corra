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

const fire = (page: Page, event: string, id: string) =>
  page.evaluate(([name, thread]) => window.dispatchEvent(new CustomEvent(name, { detail: thread })), [event, id])

const nestedUnder = (page: Page, href: string) => page.locator(`aside a[href="${href}"]`).evaluate((a) => a.classList.contains('pl-7'))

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

test('sub-threads stay under their parent whichever of them is settled', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    await page.locator('nav a[href="#/t/open-parent"]').waitFor()
    const listed = () => page.locator('nav a[href^="#/t/"]').evaluateAll((links) => links.map((a) => a.getAttribute('href')))
    assert.deepEqual(await listed(), ['#/t/plain-open', '#/t/settled-parent', '#/t/open-parent'])
    const settled = page.locator('aside button', { hasText: /^Settled/ })
    assert.equal(await settled.count(), 0)
    const toggles = page.getByRole('button', { name: 'Show 2 threads under this one' })
    assert.equal(await toggles.count(), 2)
    await toggles.last().click()
    await page.locator('nav a[href="#/t/open-child"]').waitFor()
    assert.deepEqual((await listed()).slice(-2), ['#/t/open-parent', '#/t/open-child'])
    await page.getByRole('button', { name: '1 settled' }).click()
    await page.locator('nav a[href="#/t/settled-child"]').waitFor()
    assert.deepEqual((await listed()).slice(-3), ['#/t/open-parent', '#/t/open-child', '#/t/settled-child'])
    assert.equal(await nestedUnder(page, '#/t/settled-child'), true)

    await fire(page, 'settle-thread', 'open-child')
    assert.deepEqual((await listed()).slice(-3), ['#/t/open-parent', '#/t/settled-child', '#/t/open-child'])
    assert.equal(await settled.count(), 0)

    await fire(page, 'settle-thread', 'open-parent')
    await page.locator('nav a[href="#/t/open-parent"]').waitFor({ state: 'detached' })
    assert.equal((await settled.locator('.num').textContent())?.trim(), '1')
    assert.deepEqual(await listed(), ['#/t/plain-open', '#/t/settled-parent'])
  } finally {
    await context.close()
  }
})

test('looking for a sub-thread shows it, though its parent matches too and is closed', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    const rows = page.locator('nav a[href^="#/t/"]')
    await page.locator('nav a[href="#/t/plain-open"]').waitFor()
    assert.equal(await page.locator('nav a[href="#/t/open-child"]').count(), 0)
    await page.getByRole('textbox', { name: 'Find a thread' }).fill('open')
    await page.locator('nav a[href="#/t/open-child"]').waitFor()
    await page.locator('nav a[href="#/t/settled-child"]').waitFor()
    await page.keyboard.press('Escape')
    await page.locator('nav a[href="#/t/open-child"]').waitFor({ state: 'detached' })
    assert.ok((await rows.count()) > 0)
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

test('the closed sidebar marks a project that waits for you and opens its threads', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 560 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/strip.html`)
    const tiles = page.getByRole('navigation', { name: 'Projects' }).getByRole('button')
    await tiles.first().waitFor()
    const labels = await tiles.evaluateAll((all) => all.map((el) => el.getAttribute('aria-label')))
    assert.equal(labels[0], 'ab')
    assert.match(labels[1] ?? '', /^abcd: ./)
    await tiles.nth(1).click()
    await page.getByRole('menuitem', { name: 'helper asks' }).click()
    assert.equal(await page.evaluate(() => location.hash), '#/t/helper%20asks')
  } finally {
    await context.close()
  }
})
