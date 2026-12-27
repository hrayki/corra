import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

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

async function menuLabels(page: Page): Promise<string[]> {
  const menu = page.getByRole('menu')
  await menu.waitFor()
  return menu.getByRole('menuitem').evaluateAll((els) => els.map((e) => e.textContent?.replace(/\s+/g, ' ').trim() ?? ''))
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
    for (const width of [1300, 900, 660, 500, 420, 340]) {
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

test('fork shows in the thread menu and on the timeline for the same threads', async () => {
  for (const [id, forks] of [
    ['a', true],
    ['b', false],
  ] as const)
    await withPage({ width: 1280, height: 800 }, `#/t/${id}`, async (page) => {
      await page.getByText('Reply a').waitFor()
      const onTimeline = await page.locator('main').getByRole('button', { name: 'Fork' }).count()
      await page.locator(`a[href="#/t/${id}"]`).click({ button: 'right' })
      const inMenu = (await menuLabels(page)).some((l) => l.startsWith('Fork'))
      assert.deepEqual([inMenu, onTimeline > 0], [forks, forks], id)
    })
})

test('Ctrl+Z brings a trashed thread back, but not while there is a draft to undo', () =>
  withPage({ width: 1326, height: 644 }, '#/t/a', async (page) => {
    const rows = page.locator('aside a[href="#/t/b"]')
    await rows.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Move to trash' }).click()
    await rows.waitFor({ state: 'detached' })
    const draft = page.locator('[data-composer]')
    await draft.click()
    await page.keyboard.type('half a thought')
    await page.keyboard.press('Control+z')
    assert.notEqual(await draft.inputValue(), 'half a thought')
    assert.equal(await rows.count(), 0)
    await draft.fill('')
    await page.keyboard.press('Control+z')
    await rows.waitFor()
    assert.equal(await page.getByRole('button', { name: /^Undo/ }).count(), 0)
  }))
