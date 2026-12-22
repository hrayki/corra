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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'header'),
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

const CARD = ['Find in thread', 'Rename', 'Pin', 'Settle', 'Fork', 'Move to trash']
const ACTIONS = ['Pin', 'Settle', 'Rename', 'Mark as unread', 'Fork', 'Move to trash']

async function menuLabels(page: Page): Promise<string[]> {
  const menu = page.getByRole('menu')
  await menu.waitFor()
  return menu.getByRole('menuitem').evaluateAll((els) => els.map((e) => e.textContent?.replace(/\s+/g, ' ').trim() ?? ''))
}

function assertActions(labels: string[]) {
  for (const action of ACTIONS)
    assert.ok(
      labels.some((l) => l.startsWith(action)),
      `${action} is missing: ${labels.join(', ')}`,
    )
}

async function withPage(viewport: { width: number; height: number }, route: string, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext({ viewport })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/header/index.html${route}`)
    await page.getByRole('heading', { name: 'Thread a' }).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

test('where a card has no room, the title floats over the chat, steps aside while you read on, and opens the card', async () => {
  await withPage({ width: 900, height: 500 }, '?popout=1#/t/a', async (page) => {
    const title = page.getByRole('button', { name: 'Thread details' })
    const shown = () => title.evaluate((el) => getComputedStyle(el.closest('.absolute')!).opacity)
    const chat = page.locator('[data-ui="timeline"] .overflow-y-auto')
    const scroll = (by: number) =>
      chat.evaluate(
        (el, by) =>
          new Promise<void>((done) => {
            el.addEventListener('scroll', () => requestAnimationFrame(() => done()), { once: true })
            el.scrollTop += by
          }),
        by,
      )
    const settles = (opacity: string) =>
      page.waitForFunction(
        (o) => getComputedStyle(document.querySelector('[aria-label="Thread details"]')!.closest('.absolute')!).opacity === o,
        opacity,
      )
    assert.equal(await shown(), '1')
    await page.locator('[data-ui="timeline"] .max-w-3xl').evaluate((el) => (el.style.minHeight = '3000px'))
    await page.waitForFunction(() => {
      const el = document.querySelector('[data-ui="timeline"] .overflow-y-auto')!
      return el.scrollTop > 0 && el.scrollTop + el.clientHeight >= el.scrollHeight - 1
    })
    await scroll(-5000)
    await settles('1')
    await scroll(400)
    await settles('0')
    await scroll(-40)
    await settles('1')
    await title.click()
    const card = page.getByRole('region', { name: 'Thread details' })
    await card.waitFor()
    for (const name of CARD) assert.equal(await card.getByRole('button', { name }).count(), 1, `${name} is missing`)
    await page.keyboard.press('Escape')
    await card.waitFor({ state: 'detached' })
  })
})

test('beside a wide chat the thread has a card, small until pointed at, in place of the header', async () => {
  const card = (page: Page) => page.getByRole('region', { name: 'Thread details' })
  const buttons = (page: Page) => card(page).evaluate((el) => [...el.querySelectorAll('button')].map((b) => b.getAttribute('aria-label')))
  await withPage({ width: 1400, height: 800 }, '?popout=1#/t/a', async (page) => {
    const found = await buttons(page)
    assert.deepEqual(
      CARD.filter((a) => !found.includes(a)),
      [],
    )
  })
  await withPage({ width: 1100, height: 800 }, '?popout=1#/t/a', async (page) => {
    assert.equal(await card(page).count(), 0)
    const small = page.getByRole('button', { name: 'Thread details' })
    await small.hover()
    await card(page).waitFor()
    await page.locator('[data-composer]').hover()
    await card(page).waitFor({ state: 'detached' })
    await small.focus()
    await page.keyboard.press('Enter')
    await page.keyboard.press('Tab')
    assert.equal(await card(page).evaluate((el) => el.contains(document.activeElement)), true)
    await page.keyboard.press('Escape')
    await card(page).waitFor({ state: 'detached' })
  })
})

test('the thread actions open by right-click in the sidebar', async () => {
  await withPage({ width: 1000, height: 800 }, '#/t/a', async (page) => {
    await page.locator('a[href="#/t/a"]').click({ button: 'right' })
    assertActions(await menuLabels(page))
  })
})

test('the command palette offers every action for the open thread when the sidebar hides them', async () => {
  await withPage({ width: 1280, height: 800 }, '#/t/a', async (page) => {
    await page.evaluate(() => window.headerFixture.openPalette())
    const palette = page.locator('[data-ui="command-palette"]')
    await palette.waitFor()
    const labels = (await palette.getByRole('button').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim())
    for (const action of ACTIONS)
      assert.ok(
        labels.some((l) => l.startsWith(action)),
        `${action} is missing from the command palette: ${labels.join(', ')}`,
      )
  })
})

test('fork shows in the thread menu and on the timeline for the same threads', async () => {
  for (const [id, title, forks] of [
    ['a', 'Thread a', true],
    ['b', 'Thread b', false],
  ] as const) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
    const page = await context.newPage()
    try {
      await page.goto(`${base}tests/header/index.html#/t/${id}`)
      await page.getByRole('heading', { name: title }).waitFor()
      await page.getByText('Reply a').waitFor()
      const onTimeline = await page.locator('main').getByRole('button', { name: 'Fork' }).count()
      await page.locator(`a[href="#/t/${id}"]`).click({ button: 'right' })
      const inMenu = (await menuLabels(page)).some((l) => l.startsWith('Fork'))
      assert.deepEqual([inMenu, onTimeline > 0], [forks, forks], title)
    } finally {
      await context.close()
    }
  }
})

test('the side panel closes from the same spot it opens from', async () => {
  for (const [viewport, route] of [
    [{ width: 1440, height: 800 }, '#/t/a'],
    [{ width: 1280, height: 800 }, '?popout=1#/t/a'],
    [{ width: 900, height: 700 }, '#/t/a'],
    [{ width: 390, height: 844 }, '#/t/a'],
  ] as const) {
    await withPage(viewport, route, async (page) => {
      const open = page.getByRole('button', { name: 'Changes, files and terminal' })
      const close = page.getByRole('button', { name: 'Close panel' })
      const spot = async (button: Locator) => {
        const box = (await button.locator('svg').boundingBox())!
        return { x: box.x, y: box.y }
      }
      const { x, y } = await spot(open)
      await page.mouse.click(x + 8, y + 8)
      await close.waitFor()
      assert.deepEqual(await spot(close), { x, y }, `moved at ${viewport.width} px`)
      assert.equal(await open.count(), 0)
      await page.mouse.click(x + 8, y + 8)
      await close.waitFor({ state: 'detached' })
      assert.deepEqual(await spot(open), { x, y })
      await open.focus()
      await page.keyboard.press('Enter')
      await close.waitFor()
      await page.keyboard.press('Enter')
      await close.waitFor({ state: 'detached' })
      assert.equal(await open.evaluate((el) => el === document.activeElement), true)
    })
  }
})
