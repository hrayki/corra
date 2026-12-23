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

test('as the bar narrows its details leave in order, and the title keeps a useful width', async () => {
  const details = {
    meter: '[aria-label*="tokens of context"] .overflow-hidden',
    branch: '[aria-label^="Branch "]',
    'pull request': 'a[href="https://example.com/pull/12034"]',
    context: '[aria-label*="tokens of context"]',
    cost: '[aria-label="Usage of this thread: $13.40"]',
  }
  const names = Object.keys(details)
  await withPage({ width: 1300, height: 700 }, '?popout=1#/t/c', async (page) => {
    const bar = page.locator('[data-ui="header"]')
    for (const selector of Object.values(details)) await bar.locator(selector).waitFor()
    const seen: string[] = []
    for (let width = 1300; width >= 400; width -= 20) {
      await page.setViewportSize({ width, height: 700 })
      const { shown, title, spills } = await bar.evaluate((el, details) => {
        const box = (at: Element) => at.getBoundingClientRect()
        return {
          shown: Object.keys(details).filter((name) => box(el.querySelector(details[name as keyof typeof details])!).width > 0),
          title: box(el.querySelector('h1 button')!).width,
          spills: [...el.querySelectorAll('*')].some((at) => box(at).right > box(el).right + 0.5),
        }
      }, details)
      assert.deepEqual(shown, names.slice(names.length - shown.length), `the wrong detail left at ${width} px`)
      assert.ok(title >= 160, `the title has ${title} px at ${width} px`)
      assert.equal(spills, false, `the bar spills at ${width} px`)
      if (seen.at(-1) !== shown.join()) seen.push(shown.join())
    }
    assert.equal(seen.length, 6, `it went ${seen.join(' then ')}`)
  })
})

test('the title opens the thread card, and Escape, a click outside and Back close it', async () => {
  for (const viewport of [
    { width: 1300, height: 700 },
    { width: 390, height: 844 },
  ])
    await withPage(viewport, '#/t/a', async (page) => {
      const title = page.getByRole('heading', { level: 1 }).getByRole('button')
      const card = page.getByRole('dialog', { name: 'Thread details' })
      const closed = () => card.waitFor({ state: 'detached' })
      await title.click()
      await card.getByRole('button', { name: 'Rename' }).waitFor()
      const [under, over] = [(await page.locator('[data-ui="header"]').boundingBox())!, (await card.boundingBox())!]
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
  await withPage({ width: 1300, height: 700 }, '#/t/b', async (page) => {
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

test('the bar names the project and a machine that is not awake only where the sidebar does not', async () => {
  for (const [route, project, machine] of [
    ['?popout=1#/t/d', 1, 1],
    ['?popout=1#/t/c', 1, 0],
    ['#/t/d', 0, 0],
  ] as const)
    await withPage({ width: 1300, height: 700 }, route, async (page) => {
      const bar = page.locator('[data-ui="header"]')
      assert.deepEqual(
        [await bar.getByText('project', { exact: true }).count(), await bar.getByText('Asleep').count()],
        [project, machine],
        route,
      )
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
