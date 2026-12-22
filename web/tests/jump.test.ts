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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'jump'),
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

async function withPage(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.clock.install()
    await page.goto(`${base}tests/jump/index.html`)
    await page.getByLabel('Hints').waitFor()
    await page.clock.pauseAt(Date.now() + 3_600_000)
    await run(page)
  } finally {
    await context.close()
  }
}

const shown = (page: Page) => page.getByLabel('Hints').textContent()

const ctrlDownOnly = (page: Page) =>
  page.evaluate(() =>
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Control', code: 'ControlLeft', ctrlKey: true, bubbles: true })),
  )

async function hintsUp(page: Page) {
  await ctrlDownOnly(page)
  await page.clock.runFor(299)
  assert.equal(await shown(page), 'hidden')
  await page.clock.runFor(1)
  assert.equal(await shown(page), 'ctrl')
}

test('Ctrl held alone shows the hints, and moving the pointer or focus with Ctrl still held keeps them', () =>
  withPage(async (page) => {
    await hintsUp(page)
    await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointermove', { ctrlKey: true, bubbles: true })))
    await page.getByLabel('Find a thread').focus()
    assert.equal(await shown(page), 'ctrl')
  }))

for (const [what, without] of [
  ['the pointer moves', (page: Page) => page.mouse.move(40, 40)],
  ['a click lands', (page: Page) => page.mouse.click(40, 40)],
  ['the window loses focus', (page: Page) => page.evaluate(() => window.dispatchEvent(new Event('blur')))],
  ['a key is pressed', (page: Page) => page.keyboard.press('a')],
] as const) {
  test(`hints whose Ctrl keyup never came hide once ${what} without Ctrl`, () =>
    withPage(async (page) => {
      await hintsUp(page)
      await without(page)
      assert.equal(await shown(page), 'hidden')
    }))
}
