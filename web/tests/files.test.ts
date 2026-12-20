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
    await page
      .getByText(/start of big file/)
      .first()
      .waitFor()
    const notice = page.getByRole('status')
    await notice.getByText('Only part of this file is shown. Download the full file to see all of it.').waitFor()
    await notice.getByRole('button', { name: 'Download full file' }).click()
    await page.waitForFunction(() =>
      window.filesCalls.some((c) => c.op === 'prepare_download' && c.thread === 't1' && c.path === 'big.txt'),
    )
  } finally {
    await context.close()
  }
})

test('a complete file preview has no truncated notice', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/files/index.html?file=small.txt`)
    await page
      .getByText(/all of small file/)
      .first()
      .waitFor()
    assert.equal(await page.getByRole('status').count(), 0)
  } finally {
    await context.close()
  }
})

test('an empty folder shows an explicit state instead of a blank panel', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/files/index.html`)
    await page
      .getByText(/start of big file/)
      .first()
      .waitFor()
    await page.getByRole('button', { name: 'Back to the files' }).click()
    await page.getByText('Empty folder').waitFor()
  } finally {
    await context.close()
  }
})
