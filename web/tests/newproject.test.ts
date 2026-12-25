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
    await page.getByRole('button', { name: 'Runs on', expanded: false }).first().click()
    await page.getByText('Modal bills its own way.').waitFor()
    await choose(page, 'Runs on', 'Agent37')
    await page.getByText('Agent37 bills its own way.').waitFor()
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

test('a new project starts where most projects run, and says what a taken or bad name does', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newproject/index.html?projects`)
    const runsOn = page.locator('button[aria-haspopup="menu"][aria-label="Runs on"]')
    await runsOn.waitFor()
    assert.match(await runsOn.innerText(), /Agent37/)
    const create = page.getByRole('button', { name: 'Create project' })
    await page.getByLabel('Name').fill('web')
    await page.getByText('You already have a web, so this one will be called web-3.').waitFor()
    assert.equal(await create.isDisabled(), false)
    await page.getByLabel('Name').fill('my app')
    await page.getByText(/Use only letters/).waitFor()
    assert.equal(await create.isDisabled(), true)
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

test('moving a project off its cloud machine says what is lost and waits for a yes', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  const updates = () => page.evaluate(() => window.newProjectCalls.filter((c) => c.op === 'update_project'))
  try {
    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&open`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Runs on', 'Agent37')
    const asked = page.getByRole('group', { name: 'Move to Agent37' })
    assert.match(await asked.innerText(), /new Agent37 machine with 4 CPUs and 8 GB.*open thread stays on the Modal one.*not pushed/s)
    assert.deepEqual(await updates(), [])
    await asked.getByRole('button', { name: 'Move to Agent37' }).click()
    await page.waitForFunction(() => window.newProjectCalls.some((c) => c.op === 'update_project'))
    assert.equal((await updates())[0].provider, 'agent37')

    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&chosen`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Runs on', 'Agent37')
    assert.match(
      await page.getByRole('group', { name: 'Move to Agent37' }).innerText(),
      /with 8 CPUs and 32 GB, and the Modal one is deleted now/,
    )

    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&chosen&again`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Kind', 'Container')
    assert.match(await page.getByRole('group', { name: 'Move to Container' }).innerText(), /is deleted now.*not pushed/s)
    assert.deepEqual(await updates(), [])
  } finally {
    await context.close()
  }
})
