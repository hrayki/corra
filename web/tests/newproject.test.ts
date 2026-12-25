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
  await page.locator(`button[aria-haspopup="menu"][aria-label="${menu}"]`).click()
  await page.getByRole('menuitem', { name: item, exact: true }).click()
}

test('a new project goes on an online computer, else an offline one, and never on a phone', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    const create = page.getByRole('button', { name: 'Create project' })
    for (const [machines, machine] of [
      ['online', 'm-online'],
      ['offline', 'm-offline'],
    ]) {
      await page.goto(`${base}tests/newproject/index.html?machines=${machines}`)
      await page.getByLabel('Name').fill('site')
      await create.click()
      const made = await page.waitForFunction(() => window.newProjectCalls.find((c) => c.op === 'create_project'))
      assert.equal((await made.jsonValue())?.machine, machine)
    }
    await page.goto(`${base}tests/newproject/index.html?machines=phone`)
    await page.getByLabel('Name').fill('site')
    assert.equal(await create.isDisabled(), true)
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
    await page.getByRole('button', { name: 'Runs on', expanded: false }).first().click()
    await choose(page, 'Runs on', 'Agent37')
    const size = page.getByRole('button', { name: 'Size', exact: true })
    await size.waitFor()
    assert.match((await size.innerText()).trim(), /8 CPUs, 32 GB/)
    await choose(page, 'Size', '8 CPUs, 64 GB')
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

test('rules, tools and env vars added to a new project are created with it', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newproject/index.html`)
    await page.getByLabel('Name').fill('setup')
    const add = async (part: string) => {
      await page.getByRole('button', { name: 'Add to the project' }).click()
      await page.getByRole('menuitem', { name: new RegExp(`^${part}`) }).click()
      return page.getByRole('group', { name: part, exact: true })
    }
    await (await add('Rules')).getByRole('textbox').fill('# Keep it small')
    await page.getByRole('button', { name: 'Rules', exact: true }).click()
    await page.getByText('Keep it small', { exact: true }).waitFor()
    const tools = (await add('Tools')).getByRole('textbox')
    await tools.fill('node@22')
    await tools.press('Enter')
    await add('Env vars')
    await choose(page, 'Attach an env var', 'Radar RADAR_TOKEN')
    await choose(page, 'Main and tags', 'On its own It pushes to the default branch and tags, and merges, on its own.')
    await page.getByRole('button', { name: 'Create project' }).click()
    await page.waitForFunction(() => window.newProjectCalls.some((c) => c.op === 'create_project'))
    const made = await page.evaluate(() => window.newProjectCalls.find((c) => c.op === 'create_project'))
    assert.equal(made?.rules, '# Keep it small')
    assert.deepEqual(made?.tools, ['node@22'])
    assert.deepEqual(made?.env, ['e1'])
    assert.equal(made?.allow_main, true)
  } finally {
    await context.close()
  }
})

test('moving a project off its cloud machine waits for a yes', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  const updates = () => page.evaluate(() => window.newProjectCalls.filter((c) => c.op === 'update_project'))
  try {
    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&open`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Runs on', 'Agent37')
    const asked = page.getByRole('group', { name: 'Move to Agent37' })
    assert.deepEqual(await updates(), [])
    await asked.getByRole('button', { name: 'Move to Agent37' }).click()
    await page.waitForFunction(() => window.newProjectCalls.some((c) => c.op === 'update_project'))
    assert.equal((await updates())[0].provider, 'agent37')

    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&chosen`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Kind', 'Container')
    await page.getByRole('group', { name: 'Move to Container' }).waitFor()
    assert.deepEqual(await updates(), [])
  } finally {
    await context.close()
  }
})
