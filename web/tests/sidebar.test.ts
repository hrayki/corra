import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'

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

const inSidebar = async (width: number, run: (page: Page, rows: Locator) => Promise<void>) => {
  const page = await browser.newPage({ viewport: { width, height: 560 } })
  try {
    await page.goto(`${base}tests/sidebar/index.html`)
    const rows = page.locator('nav a[href^="#/t/"]')
    await rows.first().waitFor()
    await run(page, rows)
  } finally {
    await page.close()
  }
}

test('a right-click menu has a corner at the pointer and stays in the window', () =>
  inSidebar(300, async (page, rows) => {
    const clickable = () =>
      rows.evaluateAll((all) =>
        all.flatMap((el) => {
          const r = el.getBoundingClientRect()
          const [x, y] = [Math.round(r.right - 10), Math.round(r.bottom - 4)]
          return el.contains(document.elementFromPoint(x, y)) ? [{ x, y }] : []
        }),
      )
    const opensAt = async ({ x, y }: { x: number; y: number }, goes: 'down' | 'up') => {
      await page.mouse.click(x, y, { button: 'right' })
      const menu = page.getByRole('menu')
      const [, top, right, bottom] = await menu.evaluate((el) => {
        const r = el.getBoundingClientRect()
        return [r.left, r.top, r.right, r.bottom].map(Math.round)
      })
      assert.deepEqual([right, goes === 'down' ? top : bottom], [x, y])
      await page.keyboard.press('Escape')
      await menu.waitFor({ state: 'detached' })
    }
    await opensAt((await clickable()).at(0)!, 'down')
    await page.locator('nav').evaluate((el) => (el.scrollTop = el.scrollHeight))
    await opensAt((await clickable()).at(-1)!, 'up')
  }))

test('Rename opens where the thread was clicked', () =>
  inSidebar(1000, async (page, rows) => {
    const row = (await rows.first().boundingBox())!
    const [x, y] = [row.x + 40, row.y + 10].map(Math.round)
    await page.mouse.click(x, y, { button: 'right' })
    await page.getByRole('menuitem', { name: 'Rename' }).click()
    const dialog = (await page.getByRole('dialog', { name: 'Rename thread' }).boundingBox())!
    assert.equal(Math.round(dialog.x), x)
    assert.ok(dialog.y > y && dialog.y < y + 20, `it opened ${dialog.y - y}px below the pointer`)
  }))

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

const change = (page: Page, id: string, to: Record<string, unknown>) =>
  page.evaluate((detail) => window.dispatchEvent(new CustomEvent('change-thread', { detail })), { id, change: to })

const rowsOf = (page: Page) =>
  page
    .locator('nav [data-vkey]')
    .evaluateAll((all) => all.map((el) => el.getAttribute('data-vkey')!).filter((key) => /^(row|all):/.test(key)))

const tops = (page: Page) =>
  page.locator('nav a[href^="#/t/"]').evaluateAll((all) => all.map((a) => Math.round(a.getBoundingClientRect().top)))

async function nesting(run: (page: Page) => Promise<void>, size = { width: 300, height: 700 }) {
  const context = await browser.newContext({ viewport: size })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    await page.locator('nav a[href="#/t/lead"]').waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

test('a thread says how many of its sub-threads work, and shows only one that needs you', async () => {
  await nesting(async (page) => {
    assert.deepEqual(await rowsOf(page), ['row:lead', 'row:settled-lead', 'row:plain'])
    const line = page.getByRole('button', { name: /^2 of 3 threads working/ })
    await line.waitFor()
    await change(page, 'reads', { status: 'waiting' })
    await page.getByRole('button', { name: /^1 of 3 threads working/ }).waitFor()
    assert.deepEqual(await rowsOf(page), ['row:lead', 'row:reads', 'row:settled-lead', 'row:plain'])
    await change(page, 'reads', { status: 'idle' })
    await change(page, 'writes', { status: 'idle' })
    await page.getByRole('button', { name: /, started by Lead$/ }).waitFor({ state: 'detached' })
    assert.deepEqual(await rowsOf(page), ['row:lead', 'row:settled-lead', 'row:plain'])
    await change(page, 'works-on', { status: 'idle' })
    await page.locator('nav a[href="#/t/settled-lead"]').waitFor({ state: 'detached' })
  })
})

test("a thread's sub-threads open from the right of its row, and anywhere else on it opens the thread", async () => {
  await nesting(async (page) => {
    const row = page.locator('nav a[href="#/t/lead"]')
    const unfold = page.getByRole('button', { name: /^2 of 3 threads working, started by Lead$/ })
    const [thread, right] = [await row.boundingBox(), await unfold.boundingBox()]
    assert.ok(thread && right)
    assert.equal(right.height, thread.height)
    await page.evaluate(() =>
      addEventListener('click', (e) => (document.title = e.target instanceof Element ? `${e.target.closest('a')?.hash}` : '')),
    )
    const click = async (x: number, y: number) => {
      await page.mouse.click(x, y)
      return [await page.title(), await unfold.getAttribute('aria-expanded')]
    }
    for (const y of [thread.y + 3, thread.y + thread.height - 3]) {
      assert.deepEqual(await click(right.x + 3, y), ['undefined', 'true'])
      assert.deepEqual(await click(right.x - 3, y), ['#/t/lead', 'true'])
      assert.deepEqual(await click(right.x + 3, y), ['undefined', 'false'])
    }
  })
})

test("an account's limits stay open while threads change", async () => {
  await nesting(
    async (page) => {
      await page.getByRole('button', { name: 'Usage limits' }).click()
      const limits = page.getByRole('button', { name: /^Claude Code/ })
      await limits.click()
      await change(page, 'reads', { status: 'waiting', updated_at: 999 })
      await page.getByRole('button', { name: /^1 of 3 threads working/ }).waitFor()
      assert.equal(await limits.getAttribute('aria-expanded'), 'true')
    },
    { width: 400, height: 700 },
  )
})

test('the line unfolds the group by keyboard, and nothing moves while its threads finish', async () => {
  await nesting(async (page) => {
    await page.locator('nav a[href="#/t/lead"]').focus()
    await page.keyboard.press('Tab')
    await page.keyboard.press('Enter')
    const open = ['row:lead', 'row:reads', 'row:writes', 'row:rests', 'all:lead']
    await page.locator('nav a[href="#/t/rests"]').waitFor()
    assert.deepEqual((await rowsOf(page)).slice(0, 5), open)
    const before = await tops(page)
    await change(page, 'reads', { status: 'idle', settled_at: 900 })
    await change(page, 'writes', { status: 'idle' })
    await page.getByRole('button', { name: /^3 threads finished/ }).waitFor()
    await change(page, 'lead', { status: 'running' })
    await page.locator('nav a[href="#/t/lead"][data-status="running"]').waitFor()
    assert.deepEqual((await rowsOf(page)).slice(0, 5), open)
    assert.deepEqual(await tops(page), before)
    await page.keyboard.press('Enter')
    await page.locator('nav a[href="#/t/rests"]').waitFor({ state: 'detached' })
  })
})

test('on a phone the part that opens the sub-threads is 44 px or more each way, beside the title', async () => {
  await nesting(
    async (page) => {
      const unfold = await page.getByRole('button', { name: /^2 of 3 threads working/ }).boundingBox()
      const title = await page.getByText('Lead', { exact: true }).boundingBox()
      assert.ok(unfold && title)
      assert.ok(Math.min(unfold.height, unfold.width) >= 44, `${unfold.width} by ${unfold.height} px`)
      assert.ok(unfold.x >= title.x + title.width, 'it covers the title')
    },
    { width: 390, height: 844 },
  )
})

test('looking for a sub-thread shows it, though its parent matches too', async () => {
  await nesting(async (page) => {
    const old = page.locator('nav a[href="#/t/old-helper"]')
    assert.equal(await old.count(), 0)
    await page.getByRole('textbox', { name: 'Find a thread' }).fill('l')
    await old.waitFor()
    await page.keyboard.press('Escape')
    await old.waitFor({ state: 'detached' })
  })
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
