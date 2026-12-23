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

test('a selected thread in an open group scrolls into view, and switching keeps the scroll position', () =>
  withSidebar(async (page) => {
    await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
    await page.evaluate(() => {
      location.hash = '#/t/c080'
    })
    await page.locator('nav a[href="#/t/c080"][aria-current="page"]').waitFor()
    const info = await boxIn(page, 'nav a[href="#/t/c080"]')
    assert.ok(info.top >= -1 && info.bottom <= info.height + 1)
    const before = await page.locator('nav').evaluate((nav) => nav.scrollTop)
    assert.ok(before > 0)
    const target = await page.evaluate(() => {
      const nav = document.querySelector('nav')
      if (!nav) return ''
      const bounds = nav.getBoundingClientRect()
      const candidate = [...nav.querySelectorAll('a[data-ui="thread-row"]')].find((el) => {
        const r = el.getBoundingClientRect()
        return el.getAttribute('href') !== '#/t/c080' && r.top >= bounds.top && r.bottom <= bounds.bottom
      })
      return candidate?.getAttribute('href') ?? ''
    })
    assert.ok(target)
    await page.locator(`nav a[href="${target}"]`).click()
    await page.locator(`nav a[href="${target}"][aria-current="page"]`).waitFor()
    assert.equal(await page.locator('nav').evaluate((nav) => nav.scrollTop), before)
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('href')), target)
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
      const { top, bottom, height } = await boxIn(page, 'nav a[href="#/t/c080"]').catch(() => ({ top: -1, bottom: -1, height: 0 }))
      assert.ok(bottom < 0 || top > height, `the open thread is still in view at ${asked}`)
    }
  }))

test('status markers, pinning, folded groups and Find stay live on a long sidebar', () =>
  withSidebar(async (page) => {
    const row = page.locator('nav a[href="#/t/d001"]')
    await row.waitFor()
    await fire(page, 'wait-thread', 'd001')
    await row.getByText('Needs you').waitFor()
    assert.equal(await row.locator('.bg-warn').count(), 1)
    await fire(page, 'idle-thread', 'd001')
    await page.waitForFunction(() => !document.querySelector('nav a[href="#/t/d001"]')?.textContent?.includes('Needs you'))
    assert.equal(await row.locator('.bg-warn').count(), 0)
    await fire(page, 'work-thread', 'd001')
    await row.getByText('Working').waitFor()
    assert.ok((await row.locator('.bg-accent').count()) >= 1)

    await fire(page, 'pin-thread', 'd050')
    await page.locator('nav section').first().getByText('Pinned', { exact: true }).waitFor()
    await page.locator('nav a[href="#/t/d050"]').waitFor()
    await fire(page, 'unpin-thread', 'd050')
    await page.locator('nav a[href="#/t/d050"]').waitFor({ state: 'detached' })

    await page.locator('nav section').first().locator('button').first().click()
    await page.locator('nav a[href="#/t/aaaa"]').waitFor({ state: 'detached' })
    assert.equal(await rows(page).count(), 0)
    await page.locator('nav section').first().locator('button').first().click()
    await page.locator('nav a[href="#/t/aaaa"]').waitFor()

    await page.locator('input[aria-label="Find a thread"]').fill('Other 42')
    await page.locator('nav a[href="#/t/d042"]').waitFor()
    assert.equal(await rows(page).count(), 1)
  }))

test('losing the hub says so and keeps every button inside the narrowest sidebar', () =>
  withSidebar(async (page) => {
    await page.evaluate(() => (document.getElementById('root')!.style.width = '216px'))
    for (const [how, words] of [
      ['alone', 'Reconnecting to the hub'],
      ['linked', 'The hub is offline'],
    ] as const) {
      await fire(page, 'lose-hub', how)
      await page.locator('aside').getByText(words).waitFor()
      const outside = await page.locator('aside').evaluate((aside) => {
        const { left, right } = aside.getBoundingClientRect()
        return [...aside.querySelectorAll('a, button')].flatMap((el) => {
          const r = el.getBoundingClientRect()
          return r.width && (r.left < left - 1 || r.right > right + 1) ? [el.getAttribute('aria-label') ?? el.textContent] : []
        })
      })
      assert.deepEqual(outside, [], `outside the sidebar with "${words}"`)
    }
  }))

for (const [device, viewport] of [
  ['desktop', { width: 1280, height: 720 }],
  ['phone', { width: 390, height: 844 }],
] as const)
  test(`rows of every state sit right under each other on a ${device}`, () =>
    withSidebar(async (page) => {
      await page.setViewportSize(viewport)
      await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
      await fire(page, 'wait-thread', 'c002')
      await fire(page, 'work-thread', 'c004')
      await fire(page, 'wait-thread', 'aaaa')
      await page.locator('nav a[href="#/t/c002"]').getByText('Needs you').waitFor()
      const check = () =>
        page.locator('nav [data-vkey="row:aaaa"], nav [data-vkey^="row:c"]').evaluateAll((slots) =>
          slots.slice(1).flatMap((slot, i) => {
            const gap = slot.getBoundingClientRect().top - slots[i]!.getBoundingClientRect().bottom
            return Math.abs(gap) > 0.6 ? [`${slot.getAttribute('data-vkey')}: ${gap}`] : []
          }),
        )
      assert.deepEqual(await check(), [])
      const quiet = await page.locator('nav a[href="#/t/c003"]').evaluate((el) => el.getBoundingClientRect().height)
      const waiting = await page.locator('nav a[href="#/t/c002"]').evaluate((el) => el.getBoundingClientRect().height)
      assert.ok(quiet < waiting, `a quiet row takes ${quiet} px, one that needs you ${waiting} px`)
      await fire(page, 'idle-thread', 'c002')
      await page.locator('nav a[href="#/t/c002"]').getByText('Needs you').waitFor({ state: 'detached' })
      assert.deepEqual(await check(), [])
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
    assert.equal(await page.evaluate(() => location.hash), '')
    await page.keyboard.press('Escape')
    await row.tap()
    assert.equal(await page.evaluate(() => location.hash), '#/t/d001')
  } finally {
    await context.close()
  }
})

test('Tab moves through offscreen virtualized rows and scrolls them into view', () =>
  withSidebar(async (page) => {
    await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
    await page.locator('nav a[href="#/t/c001"]').waitFor()
    await page.locator('nav a[href="#/t/aaaa"]').focus()
    const hrefs: string[] = []
    for (let i = 0; i < 25; i++) {
      await page.keyboard.press('Tab')
      const info = await page.evaluate(() => {
        const nav = document.querySelector('nav')
        const active = document.activeElement
        if (!nav || !active) return null
        const n = nav.getBoundingClientRect()
        const r = active.getBoundingClientRect()
        return {
          inNav: nav.contains(active),
          href: active.getAttribute('href'),
          visible: r.top >= n.top - 1 && r.bottom <= n.bottom + 1,
          scroll: nav.scrollTop,
        }
      })
      assert.ok(info?.inNav, `focus left the sidebar on Tab ${i + 1}`)
      assert.ok(info.visible, `focused row was clipped on Tab ${i + 1}`)
      if (info.href) hrefs.push(info.href)
    }
    assert.equal(new Set(hrefs).size, hrefs.length)
    assert.equal(hrefs.at(-1), '#/t/c024')
    assert.ok((await page.locator('nav').evaluate((nav) => nav.scrollTop)) > 0)
  }))

test('Tab still reaches the next row when the list has scrolled but not redrawn yet', () =>
  withSidebar(async (page) => {
    await page.locator('nav button[aria-label="Show 100 threads under this one"]').click()
    await page.locator('nav a[href="#/t/c001"]').waitFor()
    const [from, to] = await page.evaluate(async () => {
      const nav = document.querySelector('nav')!
      const last = [...nav.querySelectorAll<HTMLElement>('a[href^="#/t/c"]')].at(-1)!
      nav.scrollTop += last.getBoundingClientRect().top - nav.getBoundingClientRect().top - nav.clientHeight / 2
      last.focus({ preventScroll: true })
      last.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }))
      await Promise.resolve()
      await Promise.resolve()
      return [last, document.activeElement].map((el) => Number(el?.getAttribute('href')?.slice(-3)))
    })
    assert.equal(to, from! + 1)
  }))

test('the Settled pane virtualizes its rows and reaches the last one', () =>
  withSidebar(async (page) => {
    await page.locator('aside button', { hasText: 'Settled' }).click()
    await page.locator('aside a[href="#/t/e080"]').waitFor()
    assert.ok((await page.locator('aside a[href^="#/t/e"]').count()) < 30)
    const scroller = page.locator('aside a[href="#/t/e080"]').locator('xpath=ancestor::div[contains(@class,"overflow-y-auto")][1]')
    await scroller.evaluate((el) => {
      el.scrollTop = el.scrollHeight
      el.dispatchEvent(new Event('scroll'))
    })
    await page.locator('aside a[href="#/t/e001"]').waitFor()
    const info = await boxIn(page, 'aside a[href="#/t/e001"]')
    assert.ok(info.top >= 0 && info.bottom <= info.height)
    assert.equal(await page.locator('aside a[href="#/t/e080"]').count(), 0)
  }))

test('the side panel thread list renders only visible rows and updates its tally live', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 720 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/sidebar/started.html`)
    const panel = page.locator('[data-ui="side-panel"]')
    await panel.locator('a[href="#/t/c001"]').waitFor()
    assert.ok((await panel.locator('a[data-ui="thread-row"]').count()) < 25)
    assert.match((await panel.locator('p').first().textContent()) ?? '', /100 finished/)
    const scroller = panel.locator('.overflow-y-auto')
    await scroller.evaluate((el) => {
      el.scrollTop = 4200
      el.dispatchEvent(new Event('scroll'))
    })
    await panel.locator('a[href="#/t/c050"]').waitFor()
    await page.waitForFunction(() => {
      const row = document.querySelector('a[href="#/t/c050"]')
      const next = document.querySelector('a[href="#/t/c051"]')
      if (!row || !next) return false
      const a = row.getBoundingClientRect()
      const b = next.getBoundingClientRect()
      return a.height > 90 && b.top - a.bottom >= -1
    })
    const layout = await panel.evaluate(() => {
      const row = document.querySelector('a[href="#/t/c050"]')
      const next = document.querySelector('a[href="#/t/c051"]')
      if (!row || !next) return null
      const a = row.getBoundingClientRect()
      const b = next.getBoundingClientRect()
      return { height: a.height, gap: b.top - a.bottom }
    })
    assert.ok(layout && layout.height > 90, `wrapped worktree row was ${layout?.height}`)
    assert.ok(layout.gap >= -1, `next row overlapped by ${-layout.gap}px`)
    await scroller.evaluate((el) => {
      el.scrollTop = el.scrollHeight
      el.dispatchEvent(new Event('scroll'))
    })
    const last = panel.locator('a[href="#/t/c100"]')
    await last.waitFor()
    const info = await boxIn(page, 'a[href="#/t/c100"]')
    assert.ok(info.top >= 0 && info.bottom <= info.height)
    assert.equal(await panel.locator('a[href="#/t/c001"]').count(), 0)
    await fire(page, 'wait-thread', 'c100')
    await last.getByText('Needs you').waitFor()
    assert.equal(await last.locator('.bg-warn').count(), 1)
    await panel.getByText('1 waiting for you').waitFor()
    assert.match((await panel.locator('p').first().textContent()) ?? '', /99 finished/)
  } finally {
    await context.close()
  }
})
