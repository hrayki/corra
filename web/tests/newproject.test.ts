import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'
import type { Machine } from '../src/proto/Machine.ts'
import type { Project } from '../src/proto/Project.ts'
import { answers, refusing, says, sent, unsent } from './hub.ts'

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
      const made = await page.waitForFunction(() => window.heard.find((c) => c.op === 'create_project'))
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
    await choose(page, 'Runs on', 'Agent37')
    const size = page.getByRole('button', { name: 'Size', exact: true })
    await size.waitFor()
    assert.match((await size.innerText()).trim(), /8 CPUs, 32 GB/)
    await choose(page, 'Size', '8 CPUs, 64 GB')
    await choose(page, 'Kind', 'Container')
    assert.match((await size.innerText()).trim(), /4 CPUs, 32 GB/)
    await page.getByLabel('Name').fill('sizes')
    await page.getByRole('button', { name: 'Create project' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'create_project'))
    const made = await page.evaluate(() => window.heard.find((c) => c.op === 'create_project'))
    assert.equal(made?.provider, 'agent37')
    assert.equal(made?.kind, 'container')
    assert.equal(made?.size, '4x32')
  } finally {
    await context.close()
  }
})

test('rules, a setup script and env vars added to a new project are created with it', async () => {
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
    await (await add('Setup script')).getByRole('textbox').fill('make')
    await add('Env vars')
    await choose(page, 'Attach an env var', 'Radar RADAR_TOKEN')
    await choose(page, 'Push to main', 'Without asking Agents push to the default branch and tags, and merge, without asking.')
    await page.getByRole('button', { name: 'Create project' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'create_project'))
    const made = await page.evaluate(() => window.heard.find((c) => c.op === 'create_project'))
    assert.equal(made?.rules, '# Keep it small')
    assert.equal(made?.script, 'make')
    assert.deepEqual(made?.env, ['e1'])
    assert.equal(made?.allow_main, true)
  } finally {
    await context.close()
  }
})

test('moving a project off its cloud machine waits for a yes', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  const page = await context.newPage()
  const updates = () => page.evaluate(() => window.heard.filter((c) => c.op === 'update_project'))
  try {
    await page.goto(`${base}tests/newproject/index.html?projects&project=p3&open`)
    await page.getByRole('button', { name: /^Modal/ }).click()
    await choose(page, 'Runs on', 'Agent37')
    const asked = page.getByRole('group', { name: 'Move to Agent37' })
    assert.deepEqual(await updates(), [])
    await asked.getByRole('button', { name: 'Move to Agent37' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'update_project'))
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

async function onProject(run: (page: Page) => Promise<void>, query = 'projects&project=p3') {
  const page = await browser.newPage({ viewport: { width: 1100, height: 1000 } })
  try {
    await page.goto(`${base}tests/newproject/index.html?${query}`)
    await run(page)
  } finally {
    await page.close()
  }
}

const press = (within: Page | Locator, name: string) => within.getByRole('button', { name, exact: true }).click()

async function opened(page: Page, fold: string | RegExp) {
  await page.getByRole('button', { name: fold }).click()
  return page.getByRole('group', { name: fold })
}

const machineIs = async (page: Page, change: Partial<Machine>) => {
  const now = await page.evaluate(() => window.machineNow())
  await says(page, { t: 'machine', machine: { ...now, ...change } })
}

const projectIs = async (page: Page, change: Partial<Project>) => {
  const now = await page.evaluate(() => window.projectNow())
  await says(page, { t: 'project', project: { ...now, ...change } })
}

test('a repo picked from the list joins the project, and one can be taken out again', () =>
  onProject(async (page) => {
    await answers(page, 'list_repos', [{ full_name: 'acme/shop', private: false, description: 'The shop', pushed_at: null }])
    const repos = await opened(page, /^Repos?$/)
    await refusing(page, 'add_repo', async (why) => {
      await press(repos, 'Add a repo')
      await repos.getByRole('button', { name: /acme\/shop/ }).click()
      await page.getByText(why).waitFor()
    })
    assert.deepEqual(await sent(page, 'list_repos'), { op: 'list_repos' })
    await press(repos, 'Add a repo')
    await repos.getByRole('button', { name: /acme\/shop/ }).click()
    assert.deepEqual(await sent(page, 'add_repo'), { op: 'add_repo', project: 'p3', github: 'acme/shop' })
    await projectIs(page, { repos: [{ name: 'shop', github: 'acme/shop' }] })
    const remove = repos.getByRole('button', { name: 'Remove acme/shop' })
    await refusing(page, 'remove_repo', async (why) => {
      await remove.click()
      await page.getByText(why).waitFor()
    })
    await remove.click()
    assert.deepEqual(await sent(page, 'remove_repo'), { op: 'remove_repo', project: 'p3', name: 'shop' })
    await projectIs(page, { repos: [] })
    await remove.waitFor({ state: 'detached' })
  }))

test('a variable made on the project page is saved and attached to the project', () =>
  onProject(async (page) => {
    await press(page, 'Add to the project')
    await page.getByRole('menuitem', { name: /^Env vars/ }).click()
    const env = page.getByRole('group', { name: 'Env vars', exact: true })
    await press(env, 'New variable')
    await env.getByRole('textbox', { name: 'Variable name' }).fill('SHOP_KEY')
    await env.getByLabel('Value', { exact: true }).fill('secret')
    await answers(page, 'set_env', { key: 'e2', label: 'SHOP_KEY', var: 'SHOP_KEY' })
    await press(env, 'Add')
    assert.deepEqual(await sent(page, 'set_env'), { op: 'set_env', label: 'SHOP_KEY', var: 'SHOP_KEY', value: 'secret' })
    assert.deepEqual(await sent(page, 'update_project'), { op: 'update_project', project: 'p3', env: ['e2'] })
  }))

test("a project's machine wakes, updates its runner, sleeps and is deleted, and a refusal says why", () =>
  onProject(async (page) => {
    const machine = await opened(page, /^Modal/)
    const power = (name: string) => page.locator('button:visible', { hasText: new RegExp(`^${name}$`) })
    await refusing(page, 'wake_project', async (why) => {
      await power('Wake').click()
      await page.getByText(why).waitFor()
    })
    await power('Wake').click()
    assert.deepEqual(await sent(page, 'wake_project'), { op: 'wake_project', project: 'p3' })
    await machineIs(page, { status: 'connected', update_pending: true })

    await press(machine, 'Update runner')
    assert.deepEqual(await sent(page, 'update_runner'), { op: 'update_runner', machine: 'm-cloud' })
    await machineIs(page, { status: 'connected', update_pending: false })

    await power('Sleep now').click()
    assert.deepEqual(await sent(page, 'sleep_project'), { op: 'sleep_project', project: 'p3' })
    await machineIs(page, { status: 'asleep' })

    await answers(page, 'reset_machine', { unsaved: ['t1'] })
    await press(machine, 'Delete machine')
    assert.ok(await unsent(page, 'reset_machine'))
    await press(machine, 'Delete machine')
    assert.deepEqual(await sent(page, 'reset_machine'), { op: 'reset_machine', project: 'p3', anyway: false })
    await refusing(page, 'reset_machine', async (why) => {
      await press(machine, 'Delete anyway')
      await page.getByText(why).waitFor()
    })
    await answers(page, 'reset_machine', { unsaved: [] })
    await press(machine, 'Delete anyway')
    assert.deepEqual(await sent(page, 'reset_machine'), { op: 'reset_machine', project: 'p3', anyway: true })
    await machineIs(page, { status: 'destroyed' })
    await machine.getByRole('button', { name: 'Delete machine' }).waitFor({ state: 'detached' })
  }, 'projects&project=p3&open'))

test('work that is not pushed is named before a project moves off its machine', () =>
  onProject(async (page) => {
    await page.evaluate(() => (window.refused.unpushed_work = 'its machine is away'))
    await opened(page, /^Modal/)
    await choose(page, 'Runs on', 'Agent37')
    const move = page.getByRole('group', { name: 'Move to Agent37' })
    await move.getByText('its machine is away').waitFor()
    assert.deepEqual(await sent(page, 'unpushed_work'), { op: 'unpushed_work', project: 'p3' })
    await page.evaluate(() => delete window.refused.unpushed_work)
    await answers(page, 'unpushed_work', [
      { repo: 'shop', folder: '/root/projects/web-2/shop', commits: 2, files: 0, elsewhere: 0, stashes: 0 },
    ])
    await press(move, 'Check again')
    await move.getByText('~/projects/web-2/shop').waitFor()
    assert.ok(await unsent(page, 'update_project'))
    await press(move, 'Move anyway')
    assert.deepEqual(await sent(page, 'update_project'), { op: 'update_project', project: 'p3', provider: 'agent37' })
    await move.waitFor({ state: 'detached' })
  }))

test('the setup runs when asked and shows how it went', () =>
  onProject(async (page) => {
    assert.deepEqual(await sent(page, 'project_setup_log'), { op: 'project_setup_log', project: 'p3' })
    await refusing(page, 'rerun_setup', async (why) => {
      await press(page, 'Run it')
      await page.getByText(why).waitFor()
    })
    await press(page, 'Run it')
    assert.deepEqual(await sent(page, 'rerun_setup'), { op: 'rerun_setup', project: 'p3' })
    const failed = { machine: 'm-cloud', ok: false, at: 1, log: 'make: *** no rule', dismissed: false }
    await says(page, { t: 'project_status', project: 'p3', setups: [failed] })
    await page.getByText('make: *** no rule').waitFor()
    await page.getByRole('button', { name: 'Run again' }).waitFor()
  }))
