import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'files', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'files'),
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

test('a truncated file preview says only part is shown and offers the full download', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/files/index.html`)
    await page.getByRole('status').getByRole('button').click()
    await page.waitForFunction(() =>
      window.filesCalls.some((c) => c.op === 'prepare_download' && c.thread === 't1' && c.path === 'big.txt'),
    )
  } finally {
    await context.close()
  }
})

test('files seen before show at once after a reload and while the machine sleeps, until the thread is deleted', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  const file = (name: string) => page.getByRole('button', { name, exact: true })
  const asked = () => page.waitForFunction(() => window.filesCalls.some((c) => c.op === 'list_dir'))
  try {
    await page.goto(`${base}tests/files/index.html?slow`)
    await asked()
    await page.evaluate(() => window.answerFolder(['before.txt', 'both.txt']))
    await file('before.txt').waitFor()

    await page.reload()
    await file('before.txt').waitFor()
    await asked()
    await page.evaluate(() => window.answerFolder(['after.txt', 'both.txt']))
    await file('after.txt').waitFor()
    assert.equal(await file('before.txt').count(), 0)

    await page.evaluate(() => window.sleepMachine())
    await page.getByText('laptop isn’t answering.').waitFor()
    assert.equal(await file('after.txt').count(), 1)

    await page.evaluate(() => window.deleteThread())
    await page.reload()
    await asked()
    await page.getByText('Loading').waitFor()
    assert.equal(await file('after.txt').count(), 0)
  } finally {
    await context.close()
  }
})
