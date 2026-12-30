import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'project-icon', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string
const blobRequests: string[] = []
const failingBlobs = new Set<string>()

const photo = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'project-icon'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'project-icon-hub',
        enforce: 'pre',
        configureServer(server) {
          server.middlewares.use((req, res, next) => {
            if (req.url?.startsWith('/blob/')) {
              blobRequests.push(req.url)
              const sha = req.url.slice('/blob/'.length).split('?')[0]
              if (failingBlobs.has(sha)) {
                res.statusCode = 401
                res.setHeader('cache-control', 'public, max-age=31536000, immutable')
                res.end('missing')
                return
              }
              res.statusCode = 200
              res.setHeader('content-type', 'image/png')
              res.end(Buffer.from(photo, 'base64'))
              return
            }
            next()
          })
        },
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

test('choosing an icon shows it in the sidebar and project page, and it can be replaced and removed', async () => {
  const context = await browser.newContext({ viewport: { width: 1100, height: 800 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/project-icon/index.html#/project/11111111-1111-4111-8111-111111111111`)
    await page.locator('aside').getByText('project one').waitFor()
    assert.equal(await page.locator('aside img[src^="/blob/"]').count(), 0)
    assert.equal(await page.locator('main h1 img[src^="/blob/"]').count(), 0)

    await chooseIcon(page)
    await page.waitForFunction(() => window.iconCalls.some((c) => c.op === 'set_project_icon'))
    const firstCalls = await page.evaluate(() => window.iconCalls)
    const first = firstCalls.find((c) => c.op === 'set_project_icon')
    assert.ok(first?.png)
    assert.ok(!first.png.includes('<svg'))
    const png = Buffer.from(first.png, 'base64')
    assert.deepEqual(png.subarray(0, 8), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))
    assert.equal(png.readUInt32BE(16), 128)
    assert.equal(png.readUInt32BE(20), 128)

    const sidebarIcon = page.locator('aside img[src^="/blob/"]')
    await sidebarIcon.waitFor()
    assert.match((await sidebarIcon.getAttribute('src')) ?? '', /^\/blob\/1{64}\?type=image%2Fpng$/)
    const pageIcon = page.locator('main h1 img[src^="/blob/"]')
    await pageIcon.waitFor()

    const green = Buffer.from(
      '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="80"><rect width="40" height="80" fill="#2b8a3e"/></svg>',
    )
    await page.getByLabel('Choose icon image').setInputFiles({ name: 'green.svg', mimeType: 'image/svg+xml', buffer: green })
    await page.waitForFunction(() => window.iconCalls.filter((c) => c.op === 'set_project_icon').length === 2)
    await page.waitForFunction(() => document.querySelector('aside img[src^="/blob/"]')?.getAttribute('src')?.includes('2'.repeat(64)))
    assert.match((await sidebarIcon.getAttribute('src')) ?? '', /^\/blob\/2{64}\?type=image%2Fpng$/)

    await page.getByRole('button', { name: 'Remove' }).click()
    await page.waitForFunction(() => window.iconCalls.some((c) => c.op === 'remove_project_icon'))
    await page.locator('aside img[src^="/blob/"]').waitFor({ state: 'detached' })
    await page.locator('main h1 img[src^="/blob/"]').waitFor({ state: 'detached' })
    assert.equal(await page.getByRole('button', { name: 'Remove' }).count(), 0)
  } finally {
    await context.close()
  }
})

const svgIcon = Buffer.from(
  '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#d9480f"/></svg>',
)

const chooseIcon = (page: Page) =>
  page.getByLabel('Choose icon image').setInputFiles({ name: 'logo.svg', mimeType: 'image/svg+xml', buffer: svgIcon })

const lettersShow = (page: Page) =>
  page.waitForFunction(() => !document.querySelector('img[src^="/blob/"]') && document.querySelectorAll('.project-tile').length > 1)

const allIconsLoaded = (page: Page) =>
  page.waitForFunction(() => {
    const images = [...document.querySelectorAll('img[src^="/blob/"]')]
    return images.length > 0 && images.every((img) => img instanceof HTMLImageElement && img.complete && img.naturalWidth > 0)
  })

for (const [name, comeBack] of [
  ['once the hub connects again', (page: Page) => page.evaluate(() => window.setHubConnection(true))],
  ['by itself after a pause', (page: Page) => page.clock.fastForward(60_000)],
] as const) {
  test(`a project icon that failed shows the project's letter and loads ${name}`, async () => {
    const context = await browser.newContext({ viewport: { width: 1100, height: 800 } })
    const page = await context.newPage()
    const sha = '1'.repeat(64)
    blobRequests.length = 0
    failingBlobs.add(sha)
    try {
      await page.clock.install()
      await page.goto(`${base}tests/project-icon/index.html#/project/11111111-1111-4111-8111-111111111111`)
      await page.locator('aside').getByText('project one').waitFor()
      await page.evaluate(() => window.setHubConnection(false))
      await page.clock.pauseAt(Date.now() + 3_600_000)
      await chooseIcon(page)
      await page.waitForFunction(() => window.iconCalls.some((c) => c.op === 'set_project_icon'))
      while (blobRequests.length === 0) await page.evaluate(() => null)
      await lettersShow(page)
      const failed = [...blobRequests]
      assert.ok(failed.every((url) => url === `/blob/${sha}?type=image%2Fpng`))

      failingBlobs.delete(sha)
      await comeBack(page)
      await allIconsLoaded(page)
      const again = blobRequests.slice(failed.length)
      assert.ok(again.length > 0)
      assert.ok(again.every((url) => url === `/blob/${sha}?type=image%2Fpng&retry=1`))
    } finally {
      failingBlobs.delete(sha)
      await context.close()
    }
  })
}

const projectPage = async (page: Page) => {
  await page.goto(`${base}tests/project-icon/index.html#/project/11111111-1111-4111-8111-111111111111`)
  await page.locator('main').getByRole('heading', { name: 'project one' }).waitFor()
}

const asked = (page: Page, op: string) => page.evaluate((name) => window.iconCalls.filter((c) => c.op === name), op)

test('a project line closed with unsaved rules keeps them until they are saved', async () => {
  const context = await browser.newContext({ viewport: { width: 1100, height: 1200 } })
  const page = await context.newPage()
  try {
    await projectPage(page)
    const line = page.locator('main').getByRole('button', { name: 'Rules', exact: true })
    assert.equal(await line.count(), 0, 'nothing is set yet')
    await page.getByRole('button', { name: 'Add to the project' }).click()
    await page.getByRole('menuitem', { name: /^Rules/ }).click()
    const rules = page.getByRole('textbox', { name: 'Rules' })
    await rules.fill('# Keep it small')
    await line.click()
    await rules.waitFor({ state: 'detached' })
    assert.equal((await asked(page, 'update_project')).length, 0)
    await line.click()
    assert.equal(await rules.inputValue(), '# Keep it small')
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    await page.getByText('Keep it small', { exact: true }).waitFor({ timeout: 2000 })
    assert.equal((await asked(page, 'update_project'))[0]?.rules, '# Keep it small')
  } finally {
    await context.close()
  }
})

test('making a manager and deleting a project each wait for a second click', async () => {
  const context = await browser.newContext({ viewport: { width: 1100, height: 1200 } })
  const page = await context.newPage()
  try {
    await projectPage(page)
    await page.locator('main').getByRole('button', { name: 'Can manage Corra', exact: true }).click()
    await page.getByRole('button', { name: 'Let it manage Corra' }).click()
    assert.equal((await asked(page, 'update_project')).length, 0)
    await page.getByRole('button', { name: 'Yes, let project one manage Corra' }).click()
    await page.waitForFunction(() => window.iconCalls.some((c) => c.op === 'update_project' && c.trusted === true))
    await page.getByRole('button', { name: 'Delete project' }).click()
    assert.equal((await asked(page, 'delete_project')).length, 0)
    await page.getByRole('button', { name: 'Delete project' }).click()
    await page.waitForFunction(() => window.iconCalls.some((c) => c.op === 'delete_project'))
  } finally {
    await context.close()
  }
})
