import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { answers, known, refusing, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const hub = path.join(web, 'tests', 'managers', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'managers'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'heard-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? hub : null),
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

async function at(route: string, run: (page: Page) => Promise<void>) {
  const page = await browser.newPage({ viewport: { width: 1200, height: 900 } })
  try {
    await page.goto(`${base}tests/managers/index.html${route}`)
    await run(page)
  } finally {
    await page.close()
  }
}

const press = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: true }).click()
const pick = async (page: Page, menu: string, item: string) => {
  await press(page, menu)
  await page.getByRole('menuitem', { name: item }).click()
}

test('a new manager starts where it was told to, under its name, and the message comes back if the hub refuses it', () =>
  at('#/new-manager', async (page) => {
    await page.getByLabel('Name', { exact: true }).fill('Personal')
    await pick(page, 'Runs on', 'Shared with Lead and Mail')
    await pick(page, 'MCP servers', 'tideboard')
    const box = page.locator('[data-composer]')
    await box.fill('Look after my mail')
    await refusing(page, 'create_manager', async (why) => {
      await press(page, 'Start')
      await page.getByText(why).waitFor()
    })
    assert.equal(await box.inputValue(), 'Look after my mail')
    await press(page, 'Start')
    const { client_id, ...asked } = await sent(page, 'create_manager')
    assert.ok(client_id)
    assert.deepEqual(asked, {
      op: 'create_manager',
      place: { on: 'shared', project: 'h-pair' },
      agent: 'claude',
      settings: {},
      name: 'Personal',
      mcp: ['s1'],
      input: [{ type: 'text', text: 'Look after my mail' }],
    })
    await page.waitForFunction(() => location.hash === '#/t/c5')
  }))

test('a server removed after it was picked leaves the new manager without it', () =>
  at('#/new-manager', async (page) => {
    await pick(page, 'MCP servers', 'tideboard')
    await page.getByRole('button', { name: 'MCP servers' }).getByText('tideboard').waitFor()
    await page.evaluate(() => window.noServers())
    await page.getByRole('button', { name: 'MCP servers' }).getByText('No MCP servers').waitFor()
    await page.locator('[data-composer]').fill('Look after my mail')
    await press(page, 'Start')
    assert.deepEqual((await sent(page, 'create_manager')).mcp, [])
  }))

test('a home never shows as a project, and a manager only among the managers', () =>
  at('#/new', async (page) => {
    await press(page, 'Project')
    assert.equal(await page.getByRole('menuitem', { name: 'site' }).count(), 1)
    assert.equal(await page.getByRole('menuitem', { name: /home-of/ }).count(), 0)
    await page.keyboard.press('Escape')
    await page.evaluate(() => window.openMove('c1'))
    const move = page.getByRole('dialog', { name: 'Move to a project' })
    await move.getByRole('button', { name: /api/ }).waitFor()
    assert.equal(await move.getByRole('button', { name: /home-of/ }).count(), 0)
    await page.keyboard.press('Escape')
    assert.equal(await page.getByText(/home-of/).count(), 0)
    const rows = page.locator('nav a[href^="#/t/"]')
    const shown = await rows.evaluateAll((all) => all.map((a) => a.getAttribute('href')))
    assert.deepEqual(shown, ['#/t/c2', '#/t/c3', '#/t/c4', '#/t/c1'])
  }))

test('turning back a manager alone on its cloud machine says first what would be lost with it', () =>
  at('#/manager/c4', async (page) => {
    await answers(page, 'unpushed_work', [
      { folder: '/root/projects/manager/notes', repo: 'notes', commits: 3, elsewhere: 0, stashes: 0, files: 0 },
    ])
    await press(page, 'Turn back into a thread')
    assert.equal((await sent(page, 'unpushed_work')).project, 'h-lone')
    await page.getByText('~/projects/manager/notes').waitFor()
    assert.ok(await unsent(page, 'end_manager'))
    await pick(page, 'Project', 'site')
    await refusing(page, 'end_manager', async (why) => {
      await press(page, 'Turn back anyway')
      await page.getByText(why).waitFor()
    })
    await press(page, 'Turn back anyway')
    assert.deepEqual(await sent(page, 'end_manager'), { op: 'end_manager', thread: 'c4', project: 'p-site' })
  }))

test('a manager that leaves a shared machine takes its env vars and script along, and one alone keeps its home', () =>
  at('#/manager/c2', async (page) => {
    await press(page, /^Modal/)
    await pick(page, 'Runs on', 'New Fly machine')
    assert.ok(await unsent(page, 'unpushed_work'))
    await press(page, 'Move')
    assert.deepEqual(await sent(page, 'make_manager'), { op: 'make_manager', thread: 'c2', place: { on: 'new', provider: 'fly' } })
    assert.deepEqual(await sent(page, 'update_project'), {
      op: 'update_project',
      project: 'h-new',
      env: ['env:notes'],
      script: 'mise install',
    })
    await page.evaluate(() => (location.hash = '#/manager/c4'))
    await page.getByRole('heading', { name: 'Lone' }).waitFor()
    await press(page, /^Modal/)
    await pick(page, 'Runs on', 'New Fly machine')
    await sent(page, 'unpushed_work')
    await press(page, 'Move')
    assert.deepEqual(await sent(page, 'update_project'), { op: 'update_project', project: 'h-lone', provider: 'fly' })
    assert.ok(await unsent(page, 'make_manager'))
  }))

test('rules are saved for one manager, and stay typed when that fails', () =>
  at('#/manager/c2', async (page) => {
    await press(page, /^Rules/)
    const box = page.getByRole('textbox', { name: 'Rules' })
    await box.fill('Ask before you merge.')
    await refusing(page, 'set_manager_rules', async (why) => {
      await press(page, 'Save')
      await page.getByText(why).waitFor()
    })
    assert.equal(await box.inputValue(), 'Ask before you merge.')
    await press(page, 'Save')
    assert.deepEqual(await sent(page, 'set_manager_rules'), { op: 'set_manager_rules', thread: 'c2', rules: 'Ask before you merge.' })
  }))

test('a thread becomes a manager where it was told to, with its new name', () =>
  at('#/new-manager/c1', async (page) => {
    await page.getByLabel('Name', { exact: true }).fill('Site keeper')
    await pick(page, 'Runs on', 'desk')
    await refusing(page, 'make_manager', async (why) => {
      await press(page, 'Make it a manager')
      await page.getByText(why).waitFor()
    })
    await press(page, 'Make it a manager')
    assert.deepEqual(await sent(page, 'give_mcp'), { op: 'give_mcp', server: 's1', to: { thread: 'c1' }, given: true })
    assert.deepEqual(await sent(page, 'make_manager'), {
      op: 'make_manager',
      thread: 'c1',
      place: { on: 'computer', machine: 'm-desk' },
    })
    await page.waitForFunction(() => location.hash === '#/t/c1')
    assert.equal((await known(page, 'thread', 'c1')).title, 'Site keeper')
  }))

test('a message from another thread names that thread and never looks like one of yours', () =>
  at('#/t/c1', async (page) => {
    const message = page.locator('[data-ui="thread-message"]')
    await message.getByText('Bump the version').waitFor()
    assert.equal(await message.getByRole('link', { name: 'Lead' }).getAttribute('href'), '#/t/c2')
    assert.equal(await message.getByText(/home-of/).count(), 0)
    assert.equal(await page.locator('[data-ui="user-message"]').count(), 0)
  }))
