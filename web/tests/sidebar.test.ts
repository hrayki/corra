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

test('collapsing the project with the open thread keeps its title in the header', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/index.html#/t/203`)
    await page.locator('nav a[href="#/t/203"][aria-current="page"]').waitFor()
    const header = page.locator('nav button').filter({ hasText: 'project 2' }).first()
    await header.click()
    await page.locator('nav a[href="#/t/203"]').waitFor({ state: 'detached' })
    assert.equal(await header.getAttribute('aria-expanded'), 'false')
    assert.match((await header.innerText()).replace(/\s+/g, ' '), /project 2 · thread 3 in project 2/)
    await header.click()
    await page.locator('nav a[href="#/t/203"][aria-current="page"]').waitFor()
  } finally {
    await context.close()
  }
})

test('a folded project holding the open thread is scrolled into view and names it', async () => {
  const context = await browser.newContext()
  await context.addInitScript(() => localStorage.setItem('corra:sidebar-folded', JSON.stringify({ 'project 5': true })))
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/index.html#/t/503`)
    const header = page.locator('nav button').filter({ hasText: 'project 5' }).first()
    await header.waitFor()
    assert.match((await header.innerText()).replace(/\s+/g, ' '), /project 5 · thread 3 in project 5/)
    const nav = await page.locator('nav').boundingBox()
    const box = await header.boundingBox()
    assert.ok(nav && box, 'the header and nav should be laid out')
    assert.ok(box.y >= nav.y - 1 && box.y + box.height <= nav.y + nav.height + 1, 'the folded header should be scrolled into view')
    assert.equal(await page.locator('nav a[href="#/t/503"]').count(), 0)
  } finally {
    await context.close()
  }
})

test('closing the settled pane when its last thread reopens leaves no empty pane behind', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    const settled = page.locator('aside button', { hasText: 'Settled' })
    await settled.click()
    await page.locator('aside a[href="#/t/settled-parent"]').waitFor()
    for (const id of ['settled-parent', 'settled-under-settled', 'settled-child']) await fire(page, 'reopen-thread', id)
    await settled.waitFor({ state: 'detached' })
    assert.equal(await page.locator('aside .min-h-44').count(), 0)
    assert.ok(await page.locator('nav').evaluate((el) => el.classList.contains('flex-1')))
  } finally {
    await context.close()
  }
})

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

test('holding Ctrl numbers the threads 1 to 9 across the whole sidebar after another project loads', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await sidebarWithLoadedProject(page)
    const rows = await numbered(page)
    assert.deepEqual(
      rows.map((r) => r.href),
      ['#/t/703', '#/t/702', '#/t/701', '#/t/603', '#/t/602', '#/t/601', '#/t/503', '#/t/502', '#/t/501'],
    )
    assert.deepEqual(
      rows.map((r) => r.num),
      ['1', '2', '3', '4', '5', '6', '7', '8', '9'],
    )
  } finally {
    await context.close()
  }
})

test('a settled child of an open parent shows in Settled and an open child of a settled parent shows among open threads', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    await page.locator('nav a[href="#/t/open-parent"]').waitFor()
    assert.deepEqual(await page.locator('nav a[href^="#/t/"]').evaluateAll((links) => links.map((a) => a.getAttribute('href'))), [
      '#/t/plain-open',
      '#/t/open-under-settled',
      '#/t/open-parent',
    ])
    assert.equal(await nestedUnder(page, '#/t/open-under-settled'), false)
    const openToggle = page.locator('nav button[title="1 thread under this one: 1 failed"]')
    await openToggle.waitFor()
    assert.equal(await openToggle.getAttribute('aria-label'), 'Show 1 thread under this one')
    assert.equal(await openToggle.locator('.bg-bad').count(), 1)
    assert.equal(await openToggle.locator('.bg-warn').count(), 0)
    await holdCtrl(page)
    await page.locator('nav a[href="#/t/open-parent"] kbd').waitFor()
    assert.deepEqual(
      (await numbered(page)).map((r) => r.num),
      ['1', '2', '3'],
    )
    const settled = page.locator('aside button', { hasText: 'Settled' })
    await settled.waitFor()
    assert.equal((await settled.locator('.num').textContent())?.trim(), '2')
    await settled.click()
    await page.locator('aside a[href="#/t/settled-child"]').waitFor()
    assert.equal(await nestedUnder(page, '#/t/settled-child'), false)
    await page.locator('aside a[href="#/t/settled-parent"]').waitFor()
    const settledToggle = page.locator('aside button[title="1 thread under this one: 1 finished"]')
    await settledToggle.waitFor()
    assert.equal(await settledToggle.locator('.bg-warn').count(), 0)
    assert.equal(await settledToggle.locator('[class*="bg-faint"]').count(), 1)
    assert.equal(await page.locator('aside a[href="#/t/settled-under-settled"]').count(), 0)
    await settledToggle.click()
    await page.locator('aside a[href="#/t/settled-under-settled"]').waitFor()
    assert.equal(await nestedUnder(page, '#/t/settled-under-settled'), true)
    assert.equal(await page.locator('nav a[href="#/t/settled-child"]').count(), 0)
  } finally {
    await context.close()
  }
})

test('a group of nested threads folds to the one that is open', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html?family`)
    await page.getByRole('button', { name: 'Show 2 threads under this one' }).click()
    await page.locator('nav a[href="#/t/c1"]').click()
    await page.locator('nav a[href="#/t/c1"][aria-current]').waitFor()
    assert.equal(await page.locator('nav a[href="#/t/c2"]').count(), 1)
    await page.getByRole('button', { name: 'Hide 2 threads under this one' }).click()
    await page.locator('nav a[href="#/t/c2"]').waitFor({ state: 'detached', timeout: 2000 })
    assert.equal(await page.locator('nav a[href="#/t/c1"]').count(), 1, 'folding hid the open thread')
  } finally {
    await context.close()
  }
})

test('settling a nested child moves it to Settled and reopening it nests it under its open parent again', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/nesting.html`)
    const openToggle = page.locator('nav button[title="1 thread under this one: 1 failed"]')
    await openToggle.waitFor()
    await fire(page, 'settle-thread', 'open-child')
    await openToggle.waitFor({ state: 'detached' })
    const settled = page.locator('aside button', { hasText: 'Settled' })
    assert.equal((await settled.locator('.num').textContent())?.trim(), '3')
    await settled.click()
    const childRow = page.locator('aside a[href="#/t/open-child"]')
    await childRow.waitFor()
    assert.equal(await nestedUnder(page, '#/t/open-child'), false)
    await fire(page, 'reopen-thread', 'open-child')
    await childRow.waitFor({ state: 'detached' })
    assert.equal((await settled.locator('.num').textContent())?.trim(), '2')
    await openToggle.waitFor()
    assert.equal(await page.locator('aside a[href="#/t/open-child"]').count(), 0)
    await openToggle.click()
    await page.locator('nav a[href="#/t/open-child"]').waitFor()
    assert.equal(await nestedUnder(page, '#/t/open-child'), true)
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

test('the closed sidebar shows what each project needs and lists its threads inside the window', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 560 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/strip.html`)
    const tiles = page.getByRole('navigation', { name: 'Projects' }).getByRole('button')
    await tiles.first().waitFor()
    const labels = await tiles.evaluateAll((all) => all.map((el) => el.getAttribute('aria-label')))
    assert.deepEqual([labels[0], labels[1], labels.at(-1)], ['ab', 'abcd: Needs you', 'last'])
    const listed = async () => {
      const menu = page.getByRole('menu')
      await menu.waitFor()
      const box = (await menu.boundingBox())!
      assert.ok(box.y >= 0 && box.y + box.height <= 560 && box.x + box.width <= 1000, `outside the window: ${JSON.stringify(box)}`)
      return menu.getByRole('menuitem').evaluateAll((all) => all.map((el) => el.querySelector('.truncate')?.textContent))
    }
    await tiles.nth(1).click()
    assert.deepEqual(await listed(), ['lead', 'helper asks', 'New thread', 'Project settings'])
    await page.keyboard.press('Escape')
    await tiles.last().click()
    assert.equal((await listed()).length, 32)
    assert.ok((await page.getByRole('menu').boundingBox())!.height > 320, 'a long list near the bottom has no room')
    await page.getByRole('menuitem', { name: 'l29' }).click()
    assert.equal(await page.evaluate(() => location.hash), '#/t/l29')
  } finally {
    await context.close()
  }
})
