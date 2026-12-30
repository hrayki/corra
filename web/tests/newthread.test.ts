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
let uploads: string[] = []
let refused: string | undefined

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'newthread'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false, proxy: {} },
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        configureServer: (s) => {
          s.middlewares.use('/upload', (req, res) => {
            const name = new URL(req.url!, 'http://x').searchParams.get('name')!
            uploads.push(name)
            req.resume().on('end', () => {
              res.statusCode = name === refused ? 502 : 200
              res.end(JSON.stringify(name === refused ? { error: 'the machine went away' } : { name, path: `/files/${name}`, size: 3 }))
            })
          })
        },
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

const folderChip = (page: Page) => page.getByRole('button', { name: 'Folder', exact: true })

const folderShown = (page: Page) => folderChip(page).getAttribute('title')

const anotherFolder = async (page: Page) => {
  await folderChip(page).click()
  await page.getByRole('menuitem', { name: 'Another folder…' }).click()
  return page.getByLabel('Folder path')
}

const typeFolder = async (page: Page, path: string) => {
  await (await anotherFolder(page)).fill(path)
  await page.getByRole('button', { name: 'Done', exact: true }).click()
}

const started = async (page: Page) => {
  await page.locator('[data-composer]').fill('ship it')
  await page.getByRole('button', { name: 'Start', exact: true }).click()
  const made = await page.waitForFunction(() => window.newThreadCalls.find((c) => c.op === 'create_thread'))
  return made.jsonValue()
}

test('a new thread pins its recent project when loaded and keeps sending there after newer activity', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
    assert.equal(await folderShown(page), '/code/alpha')
    await typeFolder(page, '/manual/alpha')
    await page.locator('[data-composer]').fill('ship it')
    await page.evaluate(() => window.newThreadFixture.addThread({ id: 't-beta', project: 'p-beta', updated_at: 100 }))
    await nextFrame(page)
    assert.match(await projectText(page), /alpha/)
    assert.doesNotMatch(await projectText(page), /beta/)
    assert.equal(await folderShown(page), '/manual/alpha')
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
    await typeFolder(page, '/manual/alpha')
    await page.locator('[data-composer]').fill('keep this draft')
    await chooseProject(page, 'beta')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('beta'))
    assert.equal(await folderShown(page), '/code/beta')
    assert.equal(await page.locator('[data-composer]').inputValue(), 'keep this draft')
    await typeFolder(page, '/manual/beta')
    await chooseProject(page, 'alpha')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('alpha'))
    assert.equal(await folderShown(page), '/manual/alpha')
    await page.evaluate(() => window.newThreadFixture.addThread({ id: 't-alpha-2', project: 'p-alpha', updated_at: 200 }))
    await chooseProject(page, 'beta')
    await page.waitForFunction(() => document.querySelector('button[aria-label="Project"]')?.textContent?.includes('beta'))
    assert.equal(await folderShown(page), '/manual/beta')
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

test('a link to a project that is gone or renamed picks no other project', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await page.evaluate(() => window.newThreadFixture.open('renamed-since'))
    await loadDefault(page)
    await projectButton(page).waitFor()
    assert.doesNotMatch(await projectText(page), /alpha|beta/)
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
    await projectButton(page).waitFor()
    assert.doesNotMatch(await projectText(page), /alpha/)
    await loadDefault(page)
    await projectButton(page).getByText('beta').waitFor()
    assert.equal(await folderShown(page), '/code/beta')
  } finally {
    await context.close()
  }
})

test('walking the machine’s folders sends the folder reached, and the project’s own counts as no other folder', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await page.evaluate(() => {
      window.machineFolders = {
        '/root': ['projects'],
        '/root/projects': ['alpha', 'other'],
        '/root/projects/alpha': ['web'],
        '/root/projects/alpha/web': [],
      }
      window.newThreadFixture.load([{ id: 'p-alpha', name: 'alpha' }])
      window.newThreadFixture.setMachineAgents('p-alpha', ['claude'])
    })
    const path = await anotherFolder(page)
    await page.getByRole('button', { name: 'web' }).click()
    await page.waitForFunction(() => document.querySelector('button[aria-label="Folder"]')?.textContent?.includes('web'))
    assert.equal(await path.inputValue(), '~/projects/alpha/web')
    await page.getByRole('button', { name: 'Up to ~/projects/alpha' }).click()
    await page.getByRole('button', { name: /^Up to ~\/projects$/ }).click()
    await page.getByRole('button', { name: 'alpha', exact: true }).last().click()
    assert.match(await folderChip(page).innerText(), /Project folder/)
    await path.fill('~/projects/ot')
    await page.getByText('No folder has this path yet').waitFor()
    await page.getByRole('button', { name: 'other' }).click()
    assert.equal(await folderShown(page), '~/projects/other')
    await path.press('Escape')
    assert.equal(await folderShown(page), '~/projects/alpha')
    assert.equal((await started(page))?.cwd, undefined)
  } finally {
    await context.close()
  }
})

test('folders the machine fails to list say so and leave the rest of the page working', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  const broke: string[] = []
  page.on('pageerror', (e) => broke.push(e.message))
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.evaluate(() => window.newThreadFixture.setMachineAgents('p-alpha', ['claude']))
    const path = await anotherFolder(page)
    await page.waitForFunction(() => window.newThreadCalls.some((c) => c.op === 'list_folders'))
    await path.fill('/typed/anyway')
    await path.press('Enter')
    assert.equal((await started(page))?.cwd, '/typed/anyway')
    assert.deepEqual(broke, [])
  } finally {
    await context.close()
  }
})

test('a fresh machine is asked for only while that choice stands', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    const machine = page.getByRole('button', { name: 'Machine', exact: true })
    const choose = async (name: string) => {
      await machine.click()
      await page.getByRole('menuitem', { name }).click()
    }
    await choose('A fresh machine')
    assert.match(await machine.innerText(), /Fresh machine/)
    assert.equal((await started(page))?.fresh, true)
    await page.evaluate(() => (window.newThreadCalls = []))
    await choose('The project’s machine')
    assert.equal((await started(page))?.fresh, undefined)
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
    for (const name of ['Project', 'Machine', 'Folder', 'Permissions', 'Model and effort', 'Start']) {
      const box = await page.getByRole('button', { name, exact: true }).boundingBox()
      assert.ok(box && box.x >= 0 && box.x + box.width <= 320 && box.width >= 32, `${name} is cut off: ${JSON.stringify(box)}`)
    }
    const model = page.getByRole('button', { name: 'Model and effort', exact: true }).locator('.truncate').first()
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

test('when one upload fails, the next Start uses the same thread and sends only what is missing', async () => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } })
  const page = await context.newPage()
  uploads = []
  refused = 'two.txt'
  try {
    await page.goto(`${base}tests/newthread/index.html`)
    await loadDefault(page)
    await page.evaluate(() => window.newThreadFixture.addThread({ id: 't-created', project: 'p-alpha' }))
    await page
      .getByLabel('Attach files')
      .setInputFiles(['one', 'two', 'three'].map((n) => ({ name: `${n}.txt`, mimeType: 'text/plain', buffer: Buffer.from(n) })))
    await page.locator('[data-composer]').fill('look at these')
    const start = page.getByRole('button', { name: 'Start', exact: true })
    await start.click()
    await page.getByText('the machine went away').waitFor()
    refused = undefined
    await start.click()
    const sent = await page.waitForFunction(() => window.newThreadCalls.find((c) => c.op === 'send'))
    const names = (await sent.jsonValue())?.input?.flatMap((p) => (p.type === 'file' ? [p.name] : []))
    assert.deepEqual(names, ['one.txt', 'two.txt', 'three.txt'])
    assert.deepEqual(uploads.toSorted(), ['one.txt', 'three.txt', 'two.txt', 'two.txt'])
    const ops = await page.evaluate(() => window.newThreadCalls.map((c) => c.op))
    assert.equal(ops.filter((op) => op === 'create_thread').length, 1)
    assert.ok(!ops.includes('delete_thread'))
  } finally {
    await context.close()
  }
})
