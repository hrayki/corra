import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'updateButton', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'updateButton'),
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

async function withButton(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext({ viewport: { width: 1326, height: 644 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/updateButton/index.html`)
    await run(page)
  } finally {
    await context.close()
  }
}

const button = (page: Page) => page.getByRole('button', { name: 'Hub update available · released v0.2.0' })
const list = (page: Page) => page.getByRole('dialog', { name: 'Updates' })
const checks = (page: Page) => page.evaluate(() => window.asked.filter((op) => op === 'hub_version').length)

test('pressing Update with an update waiting shows it and checks again', () =>
  withButton(async (page) => {
    await button(page).click()
    await list(page).getByTitle('v0.2.0').waitFor()
    await list(page).getByText('Checking…').waitFor()
    assert.equal(await checks(page), 1)
    await page.evaluate(() => window.hubAnswers({ update: 'v0.2.0' }))
    await list(page).getByText('Checked just now').waitFor()
    await list(page).getByRole('button', { name: 'Check again' }).click()
    await list(page).getByText('Checking…').waitFor()
    assert.equal(await checks(page), 2)
    await page.evaluate(() => window.hubAnswers({ check_error: 'no network' }))
    await list(page).getByText("Couldn't check for updates: no network").waitFor()
    assert.ok(await list(page).getByTitle('v0.2.0').isVisible(), 'the update should stay listed')
  }))

test('closing the updates while they are being checked keeps them closed', () =>
  withButton(async (page) => {
    await button(page).click()
    await list(page).getByText('Checking…').waitFor()
    await page.keyboard.press('Escape')
    await list(page).waitFor({ state: 'detached' })
    await page.evaluate(() => window.hubAnswers({ update: 'v0.2.0' }))
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    assert.equal(await list(page).count(), 0)
  }))
