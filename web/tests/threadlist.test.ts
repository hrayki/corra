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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'threadlist'),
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

const rows = (page: Page, scope: string) => page.locator(`${scope} a[data-ui="thread-row"]`)

test('the side panel Threads tab renders a first chunk and grows it on demand and on focus', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/threadlist/started.html`)
    const list = rows(page, 'body')
    await list.first().waitFor()
    assert.equal(await list.count(), 16)
    assert.match(await page.locator('body').innerText(), /Started from this thread/)
    assert.match(await page.locator('body').innerText(), /40 finished/)
    await page.locator('button', { hasText: 'Show 24 more' }).evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await list.count(), 36)
    await page.locator('button', { hasText: 'Show 4 more' }).evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await list.count(), 40)
    assert.equal(await page.locator('button', { hasText: 'Show' }).count(), 0)
  } finally {
    await context.close()
  }
  const again = await browser.newContext()
  const page2 = await again.newPage()
  try {
    await page2.goto(`${base}tests/threadlist/started.html`)
    const list = rows(page2, 'body')
    await list.first().waitFor()
    assert.equal(await list.count(), 16)
    await list.last().focus()
    await list.nth(20).waitFor()
    assert.equal(await rows(page2, 'body').count(), 36)
  } finally {
    await again.close()
  }
})

test('scrolling the side panel Threads tab to the end grows it without a click', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/threadlist/started.html`)
    const list = rows(page, 'body')
    await list.first().waitFor()
    assert.equal(await list.count(), 16)
    await page.evaluate(() => {
      const scroller = document.querySelector('div.overflow-y-auto')
      if (scroller) scroller.scrollTop = scroller.scrollHeight
    })
    await page.waitForFunction(() => document.querySelectorAll('a[data-ui="thread-row"]').length > 16)
    assert.ok((await list.count()) > 16)
  } finally {
    await context.close()
  }
})

test('the project page renders a first chunk of its threads and grows it on demand', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/threadlist/project.html`)
    await page.locator('a[href="#/t/a040"]').waitFor()
    assert.equal(await page.locator('a[data-ui="thread-row"]').count(), 20)
    await page.locator('button', { hasText: 'Show 20 more' }).evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await page.locator('a[data-ui="thread-row"]').count(), 40)
    assert.equal(await page.locator('button', { hasText: 'Show' }).count(), 0)
  } finally {
    await context.close()
  }
})

const loadSidebar = async (page: Page, hash = '') => {
  await page.goto(`${base}tests/sidebar/chunked.html${hash}`)
  await page.locator('nav a[href="#/t/b030"]').waitFor()
}

test('the sidebar renders a first chunk of pinned, group, nested and settled threads and grows each on demand', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    const sections = page.locator('nav section')
    assert.equal(await sections.nth(0).locator('a[data-ui="thread-row"]').count(), 12)
    await sections
      .nth(0)
      .locator('button', { hasText: 'Show 18 more' })
      .evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await sections.nth(0).locator('a[data-ui="thread-row"]').count(), 30)

    assert.equal(await sections.nth(1).locator('a[data-ui="thread-row"]').count(), 6)
    await sections
      .nth(1)
      .locator('button', { hasText: 'Show 35 more' })
      .evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await sections.nth(1).locator('a[data-ui="thread-row"]').count(), 26)
    await sections
      .nth(1)
      .locator('button', { hasText: 'Show 15 more' })
      .evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await sections.nth(1).locator('a[data-ui="thread-row"]').count(), 41)
    await sections
      .nth(1)
      .locator('button', { hasText: 'Show fewer' })
      .evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await sections.nth(1).locator('a[data-ui="thread-row"]').count(), 6)

    const toggle = page.locator('button[aria-label="Show 40 threads under this one"]')
    await toggle.click()
    const nested = page.locator('nav a[data-chunk-list^="nest:"]')
    assert.equal(await nested.count(), 12)
    await page.locator('nav button', { hasText: 'Show 28 more' }).evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await nested.count(), 32)
    await page.locator('nav button', { hasText: 'Show 8 more' }).evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await nested.count(), 40)
    await page.locator('button[aria-label="Hide 40 threads under this one"]').click()
    assert.equal(await nested.count(), 0)
    await toggle.click()
    assert.equal(await nested.count(), 12)

    await page.locator('aside button', { hasText: 'Settled' }).click()
    const settled = page.locator('aside div.overflow-y-auto a[data-ui="thread-row"]')
    await settled.first().waitFor()
    assert.equal(await settled.count(), 12)
    await page
      .locator('aside button', { hasText: 'Show 18 more' })
      .last()
      .evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await settled.count(), 30)
  } finally {
    await context.close()
  }
})

test('focusing the last rendered nested row grows the nested list so Tab can continue into it', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    await page.locator('button[aria-label="Show 40 threads under this one"]').click()
    const nested = page.locator('nav a[data-chunk-list^="nest:"]')
    assert.equal(await nested.count(), 12)
    await nested.last().focus()
    await nested.nth(20).waitFor()
    const target = await nested.nth(12).getAttribute('href')
    await page.keyboard.press('Tab')
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('href')), target)
  } finally {
    await context.close()
  }
})

test('a status change on a nested thread beyond the first chunk still reaches its row and the toggle tally', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    await page.locator('button[aria-label="Show 40 threads under this one"]').click()
    await page.evaluate(() => window.dispatchEvent(new CustomEvent('set-status', { detail: 'c001:waiting' })))
    await page.locator('nav a[href="#/t/c001"]', { hasText: 'Needs you' }).waitFor()
    await page.evaluate(() => window.dispatchEvent(new CustomEvent('set-status', { detail: 'c035:waiting' })))
    await page.locator('button[title*="2 waiting for you"]').waitFor()
  } finally {
    await context.close()
  }
})

test('opening a thread deep in a nested list renders it and scrolls it into view in the sidebar', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page, '#/t/c035')
    const row = page.locator('nav a[href="#/t/c035"]')
    await row.waitFor()
    assert.ok((await page.locator('nav a[data-chunk-list^="nest:"]').count()) >= 35)
    await page.waitForFunction(() => {
      const el = document.querySelector('nav a[href="#/t/c035"]')
      const nav = document.querySelector('nav')
      if (!el || !nav) return false
      const r = el.getBoundingClientRect()
      const b = nav.getBoundingClientRect()
      return r.top >= b.top && r.bottom <= b.bottom && nav.scrollTop > 0
    })
  } finally {
    await context.close()
  }
})

test('opening Settled with a deep settled thread current renders it and scrolls it into view', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page, '#/t/d025')
    await page.locator('aside button', { hasText: 'Settled' }).click()
    await page.locator('aside div.overflow-y-auto a[href="#/t/d025"]').waitFor()
    await page.waitForFunction(() => {
      const el = document.querySelector('aside div.overflow-y-auto a[href="#/t/d025"]')
      const box = document.querySelector('aside div.overflow-y-auto')
      if (!el || !box) return false
      const r = el.getBoundingClientRect()
      const b = box.getBoundingClientRect()
      return r.top >= b.top && r.bottom <= b.bottom
    })
  } finally {
    await context.close()
  }
})

test('Find narrows the sidebar to the match and collapsing a group hides its rows', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    const navRows = page.locator('nav a[data-ui="thread-row"]')
    await page.locator('input[aria-label="Find a thread"]').fill('Plain thread 7')
    await page.locator('nav a[href="#/t/a007"]').waitFor()
    assert.equal(await navRows.count(), 1)
    await page.locator('input[aria-label="Find a thread"]').fill('')
    await page.locator('nav section').nth(1).locator('a[data-ui="thread-row"]').first().waitFor()
    const header = page.locator('nav section button[aria-expanded="true"]')
    await header.evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await page.locator('nav section').nth(1).locator('a[data-ui="thread-row"]').count(), 0)
    await page.locator('nav section button[aria-expanded="false"]').evaluate((b: HTMLButtonElement) => b.click())
    assert.equal(await page.locator('nav section').nth(1).locator('a[data-ui="thread-row"]').count(), 6)
  } finally {
    await context.close()
  }
})

test('Ctrl+number still numbers the first nine rows and jumps to the chosen one', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    await page.evaluate(() =>
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Control', code: 'ControlLeft', ctrlKey: true, bubbles: true })),
    )
    await page.locator('nav a[href="#/t/b030"] kbd').waitFor()
    const numbered = await page.locator('nav a[href^="#/t/"]').evaluateAll((links) =>
      links.flatMap((a) => {
        const num = a.querySelector('kbd')?.textContent?.trim()
        return num ? [{ href: a.getAttribute('href'), num }] : []
      }),
    )
    assert.deepEqual(
      numbered.map((r) => r.href),
      ['#/t/b030', '#/t/b029', '#/t/b028', '#/t/b027', '#/t/b026', '#/t/b025', '#/t/b024', '#/t/b023', '#/t/b022'],
    )
    assert.deepEqual(
      numbered.map((r) => r.num),
      ['1', '2', '3', '4', '5', '6', '7', '8', '9'],
    )
    const got = await page.evaluate(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '3', code: 'Digit3', ctrlKey: true, shiftKey: true, bubbles: true }))
      return location.hash
    })
    assert.equal(got, '#/t/b028')
  } finally {
    await context.close()
  }
})

test('clicking a low rendered row in a scrolled chunked sidebar keeps it focused and current', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await loadSidebar(page)
    const nav = page.locator('nav')
    await nav.evaluate((n) => (n.scrollTop = n.scrollHeight))
    assert.ok((await nav.evaluate((n) => n.scrollTop)) > 0)
    await nav.locator('a[href^="#/t/"]').last().click()
    const href = await page.evaluate(() => document.activeElement?.getAttribute('href'))
    assert.ok(href)
    await nav.locator(`a[href="${href}"][aria-current="page"]`).waitFor()
    assert.ok((await nav.evaluate((n) => n.scrollTop)) > 0)
  } finally {
    await context.close()
  }
})
