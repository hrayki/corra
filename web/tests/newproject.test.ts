import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeHub = path.join(web, 'tests', 'newproject', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'newproject'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? fakeHub : null),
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

const choose = async (page: Page, menu: string, item: string) => {
  await page.getByRole('button', { name: menu, exact: true }).click()
  await page.getByRole('menuitem', { name: item, exact: true }).click()
}

test('a new project prefers an online computer over an offline one or a phone', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newproject/index.html?machines=online`)
    const runsOn = page.getByRole('button', { name: 'Runs on', exact: true })
    await runsOn.waitFor()
    assert.match(await runsOn.innerText(), /Online laptop/)
    await page.getByLabel('Name').fill('online')
    await page.getByRole('button', { name: 'Create project' }).click()
    await page.waitForFunction(() => window.newProjectCalls.some((c) => c.op === 'create_project'))
    const made = await page.evaluate(() => window.newProjectCalls.find((c) => c.op === 'create_project'))
    assert.equal(made?.machine, 'm-online')
    assert.equal(made?.provider, undefined)
  } finally {
    await context.close()
  }
})

test('a new project uses an offline computer over an auto-picked phone, and never auto-picks a phone alone', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newproject/index.html?machines=offline`)
    const runsOn = page.getByRole('button', { name: 'Runs on', exact: true })
    await runsOn.waitFor()
    assert.match(await runsOn.innerText(), /Offline laptop/)
    await page.goto(`${base}tests/newproject/index.html?machines=phone`)
    await page.getByLabel('Name').waitFor()
    assert.equal(await page.getByRole('button', { name: 'Runs on', exact: true }).count(), 0)
    assert.equal(await page.getByRole('button', { name: 'Create project' }).isDisabled(), true)
  } finally {
    await context.close()
  }
})

test('switching provider or kind refits the new project size to a whole shape it offers', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newproject/index.html`)
    await page.getByRole('heading', { name: 'New project' }).waitFor()
    await choose(page, 'CPUs up to', '8 CPUs')
    await choose(page, 'Memory up to', '16 GB')
    await choose(page, 'Runs on', 'Agent37')
    const size = page.getByRole('button', { name: 'Size', exact: true })
    await size.waitFor()
    assert.match((await size.innerText()).trim(), /8 CPUs, 32 GB/)
    await size.click()
    const offered = (await page.getByRole('menuitem').allTextContents()).map((s) => s.replace('✓', '').trim())
    assert.deepEqual(offered, [
      '2 CPUs, 4 GB',
      '2 CPUs, 8 GB',
      '4 CPUs, 8 GB',
      '4 CPUs, 16 GB',
      '4 CPUs, 32 GB',
      '8 CPUs, 32 GB',
      '8 CPUs, 64 GB',
    ])
    await page.getByRole('menuitem', { name: '8 CPUs, 64 GB', exact: true }).click()
    await choose(page, 'Kind', 'Container')
    assert.match((await size.innerText()).trim(), /4 CPUs, 32 GB/)
    await page.getByLabel('Name').fill('sizes')
    await page.getByRole('button', { name: 'Create project' }).click()
    await page.waitForFunction(() => window.newProjectCalls.some((c) => c.op === 'create_project'))
    const made = await page.evaluate(() => window.newProjectCalls.find((c) => c.op === 'create_project'))
    assert.equal(made?.provider, 'agent37')
    assert.equal(made?.kind, 'container')
    assert.equal(made?.size, '4x32')
  } finally {
    await context.close()
  }
})
