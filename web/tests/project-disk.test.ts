import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'project-disk', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'project-disk'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'project-disk-hub',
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

test('project settings show and save the disk size within its kind and shape', async () => {
  const context = await browser.newContext({ viewport: { width: 1100, height: 800 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/project-disk/index.html#/project/11111111-1111-4111-8111-111111111111`)
    const disk = page.getByRole('button', { name: 'Disk', exact: true })
    await disk.waitFor()
    assert.match((await disk.innerText()).trim(), /80 GB/)
    await disk.click()
    assert.equal(await page.getByRole('menuitem').count(), 99)
    await page.getByRole('menuitem', { name: '60 GB', exact: true }).click()
    await page.waitForFunction(() => window.diskCalls.some((c) => c.op === 'update_project' && c.disk_gb === 60))
    const saved = await page.evaluate(() => window.diskCalls.find((c) => c.op === 'update_project'))
    assert.equal(saved?.project, '11111111-1111-4111-8111-111111111111')
    assert.match((await disk.innerText()).trim(), /60 GB/)
  } finally {
    await context.close()
  }
})
