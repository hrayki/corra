import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeHub = path.join(web, 'tests', 'newthread', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'newthread'),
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

const projectButton = (page: Page) => page.getByRole('button', { name: 'Project', exact: true })
const projectText = (page: Page) => projectButton(page).innerText()

const loadDefault = (page: Page) =>
  page.evaluate(() =>
    window.newThreadFixture.load(
      [
        { id: 'p-alpha', name: 'alpha', path: '/code/alpha' },
        { id: 'p-beta', name: 'beta', path: '/code/beta' },
      ],
      [{ id: 't-alpha', project: 'p-alpha', updated_at: 10 }],
    ),
  )

const chooseProject = async (page: Page, name: string) => {
  await projectButton(page).click()
  await page.getByRole('menuitem', { name }).click()
}

test('a new thread pins its recent project when loaded and keeps sending there after newer activity', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
    const folder = page.getByLabel('Folder path')
    assert.equal(await folder.inputValue(), '/code/alpha')
    await folder.fill('/manual/alpha')
    await page.locator('[data-composer]').fill('ship it')
    await page.evaluate(() => window.newThreadFixture.addThread({ id: 't-beta', project: 'p-beta', updated_at: 100 }))
    await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 20)))
    assert.match(await projectText(page), /alpha/)
    assert.doesNotMatch(await projectText(page), /beta/)
    assert.equal(await folder.inputValue(), '/manual/alpha')
    assert.equal(await page.locator('[data-composer]').inputValue(), 'ship it')
    await page.getByRole('button', { name: 'Start', exact: true }).click()
    await page.waitForFunction(() => window.newThreadCalls.some((c) => c.op === 'create_thread'))
    const made = await page.evaluate(() => window.newThreadCalls.find((c) => c.op === 'create_thread'))
    assert.equal(made?.project, 'p-alpha')
    assert.equal(made?.cwd, '/manual/alpha')
  } finally {
    await context.close()
  }
})

test('explicit project choices stick, manual folders are kept per project, and removing it does not switch projects', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
    const folder = page.getByLabel('Folder path')
    await folder.fill('/manual/alpha')
    await page.locator('[data-composer]').fill('keep this draft')
    await chooseProject(page, 'beta')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('beta'))
    assert.equal(await folder.inputValue(), '/code/beta')
    assert.equal(await page.locator('[data-composer]').inputValue(), 'keep this draft')
    await folder.fill('/manual/beta')
    await chooseProject(page, 'alpha')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
    assert.equal(await folder.inputValue(), '/manual/alpha')
    await page.evaluate(() => window.newThreadFixture.addThread({ id: 't-alpha-2', project: 'p-alpha', updated_at: 200 }))
    await chooseProject(page, 'beta')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('beta'))
    assert.equal(await folder.inputValue(), '/manual/beta')
    await page.evaluate(() => window.newThreadFixture.removeProject('p-beta'))
    await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 20)))
    const text = await projectText(page)
    assert.doesNotMatch(text, /alpha/)
    assert.doesNotMatch(text, /beta/)
    assert.equal(await page.getByRole('button', { name: 'Start', exact: true }).isDisabled(), true)
    assert.equal(await page.locator('[data-composer]').inputValue(), 'keep this draft')
  } finally {
    await context.close()
  }
})

test('a project passed to the new thread route is chosen instead of the recent one', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await page.evaluate(() => window.newThreadFixture.open('beta'))
    await loadDefault(page)
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('beta'))
    assert.equal(await page.getByLabel('Folder path').inputValue(), '/code/beta')
  } finally {
    await context.close()
  }
})

test('a project on a codex-only machine defaults a new thread to Codex', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.evaluate(() => window.newThreadFixture.setMachineAgents('p-alpha', ['codex']))
    await page.waitForFunction(() => document.querySelector('button[aria-label="Agent"]')?.textContent?.includes('Codex'))
    assert.match(await page.getByRole('button', { name: 'Agent', exact: true }).innerText(), /Codex/)
    await page.locator('[data-composer]').fill('ship it')
    await page.getByRole('button', { name: 'Start', exact: true }).click()
    await page.waitForFunction(() => window.newThreadCalls.some((c) => c.op === 'create_thread'))
    const made = await page.evaluate(() => window.newThreadCalls.find((c) => c.op === 'create_thread'))
    assert.equal(made?.agent, 'codex')
  } finally {
    await context.close()
  }
})
