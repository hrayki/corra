import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'header', 'transport.ts')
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
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? fakeTransport : null),
      },
    ],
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
    await page.getByRole('heading', { level: 1 }).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

test('as the chat narrows the message box keeps every control whole and apart', async () => {
  const controls = [
    '[aria-label="Permissions"]',
    '[aria-label*="tokens of context"]',
    '[aria-label="Model and effort"]',
    '[aria-label="Send"]',
  ]
  await withPage({ width: 1300, height: 700 }, '?popout=1#/t/c', async (page) => {
    const box = page.locator('[data-ui="composer"]')
    for (const selector of controls) await box.locator(selector).waitFor()
    for (let width = 1300; width >= 340; width -= 40) {
      await page.setViewportSize({ width, height: 700 })
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
      const wrong = await box.evaluate((el, controls) => {
        const own = el.getBoundingClientRect()
        const field = el.querySelector('[data-composer]')!.getBoundingClientRect()
        const at = controls.map((c) => el.querySelector(c)!.getBoundingClientRect())
        return controls.filter((_, i) => {
          const r = at[i]!
          const next = at[i + 1]
          const inLine = field.top < r.bottom && field.bottom > r.top
          const onField = inLine && r.left < field.right - 0.5 && r.right > field.left + 0.5
          return r.width < 16 || r.left < own.left || r.right > own.right + 0.5 || (next && r.right > next.left + 0.5) || onField
        })
      }, controls)
      assert.deepEqual(wrong, [], `at ${width} px`)
    }
  })
})

test('the context in the message box opens its numbers with the cost', async () => {
  await withPage({ width: 1300, height: 700 }, '?popout=1#/t/c', async (page) => {
    await page.locator('[data-ui="composer"] [aria-label*="tokens of context"]').click()
    const card = page.getByRole('dialog', { name: 'Context and cost' })
    await card.getByText('tokens of context').waitFor()
    await card.getByText('$13.40').first().waitFor()
    await page.keyboard.press('Escape')
    await card.waitFor({ state: 'detached' })
  })
})

test('the title opens the thread card, and Escape, a click outside and Back close it', async () => {
  for (const [viewport, route] of [
    [{ width: 1300, height: 700 }, '?popout=1#/t/a'],
    [{ width: 390, height: 844 }, '#/t/a'],
  ] as const)
    await withPage(viewport, route, async (page) => {
      const title = page.getByRole('heading', { level: 1 }).getByRole('button')
      const card = page.getByRole('dialog', { name: 'Thread details' })
      const closed = () => card.waitFor({ state: 'detached' })
      await title.click()
      await card.getByRole('button', { name: 'Rename' }).waitFor()
      const [under, over] = [(await title.boundingBox())!, (await card.boundingBox())!]
      assert.ok(over.y >= under.y + under.height && over.x >= 0 && over.x + over.width <= viewport.width)
      await page.keyboard.press('Escape')
      await closed()
      assert.equal(await title.evaluate((el) => el === document.activeElement), true)
      await title.click()
      await card.waitFor()
      await page.mouse.click(viewport.width - 20, viewport.height - 20)
      await closed()
      await title.focus()
      await page.keyboard.press('Enter')
      await card.waitFor()
      await page.goBack()
      await closed()
      assert.match(page.url(), /#\/t\/a$/)
    })
})

test('a reload with the thread card open stays on the thread', async () => {
  await withPage({ width: 1300, height: 700 }, '?popout=1#/t/b', async (page) => {
    await page.evaluate(() => (location.hash = '#/t/a'))
    await page.reload()
    await page.getByRole('heading', { name: 'Thread a' }).getByRole('button').click()
    await page.waitForFunction(() => history.state === 'over')
    await page.reload()
    await page.waitForFunction(() => history.state === null)
    await page.getByRole('heading', { name: 'Thread a' }).waitFor()
    assert.match(page.url(), /#\/t\/a$/)
  })
})

test('the corner names the project and a machine that is not awake only where the sidebar does not', async () => {
  for (const [route, project, machine] of [
    ['?popout=1#/t/d', 1, 1],
    ['?popout=1#/t/c', 1, 0],
    ['#/t/d', 0, 0],
  ] as const)
    await withPage({ width: 1300, height: 700 }, route, async (page) => {
      const corner = page.locator('[data-ui="timeline"] > header')
      assert.deepEqual(
        [await corner.getByText('project', { exact: true }).count(), await corner.getByText('Asleep').count()],
        [project, machine],
        route,
      )
    })
})

test('resting on a thread in the sidebar opens its card, and a click or leaving puts it away', async () => {
  await withPage({ width: 1300, height: 800 }, '#/t/a', async (page) => {
    const row = page.locator('a[href="#/t/c"]')
    const card = page.getByRole('dialog', { name: 'Thread details' })
    await row.hover()
    await card.getByText('river-levels-with-flood-warnings').waitFor()
    const [from, at] = [(await row.boundingBox())!, (await card.boundingBox())!]
    assert.ok(at.x >= from.x + from.width && at.y >= 0 && at.y + at.height <= 800, 'the card covers the sidebar or leaves the window')
    await card.getByRole('button', { name: 'Pin' }).hover()
    assert.ok(await card.isVisible())
    await page.mouse.move(1000, 700)
    await card.waitFor({ state: 'detached' })
    await row.hover()
    await card.waitFor()
    await card.getByRole('button', { name: 'Changes' }).click()
    await page.getByRole('button', { name: 'Close panel' }).waitFor()
    assert.match(page.url(), /#\/t\/c$/)
    assert.equal(await card.count(), 0)
  })
})

test('the message box is one line until its text needs more, also when the chat narrows', async () => {
  await withPage({ width: 1300, height: 800 }, '?popout=1#/t/a', async (page) => {
    const box = page.locator('[data-ui="composer"]')
    const field = page.locator('[data-composer]')
    const tall = async () => Math.round((await box.boundingBox())!.height)
    const line = await tall()
    await field.fill('Show the river levels on the map, and warn about floods early')
    assert.equal(await tall(), line)
    await page.setViewportSize({ width: 420, height: 800 })
    await page.waitForFunction((line) => {
      const field = document.querySelector('[data-composer]')!
      return document.querySelector('[data-ui="composer"]')!.clientHeight > line && field.scrollHeight <= field.clientHeight
    }, line)
    await page.setViewportSize({ width: 1300, height: 800 })
    await field.fill('')
    assert.equal(await tall(), line)
    await field.fill('one\ntwo')
    assert.ok((await tall()) > line)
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
    const labels = (await palette.getByRole('option').allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim())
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
