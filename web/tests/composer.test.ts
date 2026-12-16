import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Route } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const recordingTransport = path.join(web, 'tests', 'composer', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'composer'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'record-calls',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? recordingTransport : null),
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

test('a message still uploading is sent after you switch to another thread, and leaves its box empty', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await page.locator('[data-composer]').fill('the train plan')
    await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('stops') })
    await page.getByRole('button', { name: 'Send' }).click()
    const upload = await reached
    await page.getByRole('button', { name: 'Open b' }).click()
    await upload.fulfill({ json: { name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 } })
    const sent = await page.waitForFunction(
      () =>
        (window as unknown as { calls: { op: string; thread: string; input: unknown }[] }).calls.find(
          (c) => c.op === 'send' && c.thread === 'a',
        )?.input,
      undefined,
      { timeout: 5000 },
    )
    assert.deepEqual(await sent.jsonValue(), [
      { type: 'file', name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 },
      { type: 'text', text: 'the train plan' },
    ])
    await page.getByRole('button', { name: 'Open a' }).click()
    assert.equal(await page.locator('[data-composer]').inputValue(), '')
    assert.equal(await page.getByLabel('Remove notes.txt').count(), 0)
  } finally {
    await context.close()
  }
})
