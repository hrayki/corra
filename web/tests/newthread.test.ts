import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page, Route } from 'playwright'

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

const nextFrame = (page: Page) => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(resolve)))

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
    await nextFrame(page)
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
    await nextFrame(page)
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

test('a link to a project that is gone or renamed picks no other project', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await page.evaluate(() => window.newThreadFixture.open('renamed-since'))
    await loadDefault(page)
    await page.getByText('No project is called renamed-since').waitFor()
    assert.match(await projectText(page), /Choose a project/)
    await page.locator('[data-composer]').fill('ship it')
    assert.ok(await page.getByRole('button', { name: 'Start' }).isDisabled())
    await chooseProject(page, 'beta')
    assert.match(await projectText(page), /beta/)
    assert.ok(await page.getByRole('button', { name: 'Start' }).isEnabled())
  } finally {
    await context.close()
  }
})

test('a link to a project this device has not heard of yet picks it once it arrives', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await page.evaluate(() => window.newThreadFixture.open('beta'))
    await page.evaluate(() => window.newThreadFixture.load([{ id: 'p-alpha', name: 'alpha', path: '/code/alpha' }]))
    await page.getByText('No project is called beta').waitFor()
    await loadDefault(page)
    await page.getByText('No project is called beta').waitFor({ state: 'detached', timeout: 3000 })
    assert.match(await projectText(page), /beta/)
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

test('every control of a new cloud thread fits a 320 px wide phone', async () => {
  const context = await browser.newContext({ viewport: { width: 320, height: 640 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.evaluate(() => window.newThreadFixture.setMachineAgents('p-alpha', ['claude']))
    for (const name of ['Project', 'Fresh machine', 'Agent', 'Permissions', 'Model and effort', 'Start']) {
      const box = await page.getByRole('button', { name, exact: true }).boundingBox()
      assert.ok(box && box.x >= 0 && box.x + box.width <= 320 && box.width >= 32, `${name} is cut off: ${JSON.stringify(box)}`)
    }
    const model = page.getByRole('button', { name: 'Model and effort', exact: true }).locator('span').first()
    assert.ok((await model.boundingBox())!.width >= 24, 'the model’s name has no room')
  } finally {
    await context.close()
  }
})

for (const attached of [false, true])
  test(`what you type while a new thread ${attached ? 'uploads its file' : 'is created'} stays in the box and isn't sent`, async () => {
    const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
    const page = await context.newPage()
    try {
      await page.goto(`${base}tests/newthread/index.html`)
      await loadDefault(page)
      await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
      await page.evaluate(() => {
        const w = window as unknown as { holdCreate: Promise<void>; releaseCreate: () => void }
        w.holdCreate = new Promise((resolve) => (w.releaseCreate = resolve))
      })
      const box = page.locator('[data-composer]')
      await box.fill('quick original text')
      let held: (r: Route) => void = () => {}
      const reached = new Promise<Route>((resolve) => (held = resolve))
      if (attached) {
        await page.route('**/upload/t-created?**', (r) => held(r))
        await page.getByLabel('Attach files').setInputFiles({ name: 'hello.txt', mimeType: 'text/plain', buffer: Buffer.from('test file') })
      }
      await page.getByRole('button', { name: 'Start', exact: true }).click()
      await page.waitForFunction(() => window.newThreadCalls.some((c) => c.op === 'create_thread'))
      await box.fill('private follow-up never submitted')
      await page.evaluate(() => (window as unknown as { releaseCreate: () => void }).releaseCreate())
      if (attached) await (await reached).fulfill({ json: { name: 'hello.txt', path: '/up/hello.txt', size: 9 } })
      const op = attached ? 'send' : 'create_thread'
      const sent = await page.waitForFunction((op) => window.newThreadCalls.find((c) => c.op === op && c.input?.length)?.input, op)
      const words = ((await sent.jsonValue()) as { type: string; text?: string }[]).filter((p) => p.type === 'text').map((p) => p.text)
      assert.deepEqual(words, ['quick original text'])
      await page.waitForFunction(() => !(document.querySelector('button[aria-label="Start"]') as HTMLButtonElement | null)?.disabled)
      assert.equal(await box.inputValue(), 'private follow-up never submitted')
    } finally {
      await context.close()
    }
  })
