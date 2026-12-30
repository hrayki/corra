import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { refusing, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'import', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'import'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'fake-hub',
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

async function withPage(run: (page: Page, calls: () => Promise<{ op: string }[]>) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/import/index.html`)
    await page.getByText('Bring in threads').waitFor()
    await run(page, () => page.evaluate(() => window.heard))
  } finally {
    await context.close()
  }
}

const signedOut = (page: Page) =>
  page.evaluate(() =>
    window.outside({
      count: 0,
      asks: false,
      looking: false,
      missed: [{ agent: 'antigravity', error: 'Antigravity needs a Google sign-in', sign_in: true }],
    }),
  )

test('an agent signed out on the computer is offered a sign-in', () =>
  withPage(async (page, calls) => {
    await signedOut(page)
    await page.getByRole('button', { name: 'Sign in' }).click()
    assert.deepEqual(await sent(page, 'agent_sign_in'), { op: 'agent_sign_in', machine: 'aa01', agent: 'antigravity' })
    assert.equal(await page.getByRole('link', { name: 'Open the sign-in page' }).getAttribute('href'), 'https://example.test/sign-in')
    await page.getByPlaceholder('Paste the code here').fill('wrong')
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByText("That sign-in didn't work").waitFor()
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByPlaceholder('Paste the code here').fill('good-code')
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByPlaceholder('Paste the code here').waitFor({ state: 'detached' })
    const finished = (await calls()).filter((c) => c.op === 'agent_finish_sign_in')
    assert.deepEqual(finished.at(-1), { op: 'agent_finish_sign_in', machine: 'aa01', attempt: 'sign-in-1', code: 'good-code' })
  }))

test('an agent that signs in with a code of its own shows it and finishes by itself', () =>
  withPage(async (page) => {
    await page.evaluate(() =>
      window.outside({
        count: 0,
        asks: false,
        looking: false,
        missed: [{ agent: 'codex', error: 'Codex needs a sign-in', sign_in: true }],
      }),
    )
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByText('ABCD-1234').waitFor()
    assert.equal(await page.getByRole('link', { name: 'example.test/device' }).getAttribute('href'), 'https://example.test/device')
    assert.equal(await page.getByRole('textbox').count(), 0)
    assert.deepEqual(await sent(page, 'agent_finish_sign_in'), {
      op: 'agent_finish_sign_in',
      machine: 'aa01',
      attempt: 'sign-in-2',
      code: '',
    })
    await page.evaluate(() => window.signedIn())
    await page.getByText('ABCD-1234').waitFor({ state: 'detached' })
    assert.ok(await unsent(page, 'agent_cancel_sign_in'))
  }))

test('a sign-in called off, or left behind when its row goes, ends on the computer too', () =>
  withPage(async (page) => {
    const signIn = page.getByRole('button', { name: 'Sign in' })
    const code = page.getByPlaceholder('Paste the code here')
    await signedOut(page)
    await signIn.click()
    await refusing(page, 'agent_cancel_sign_in', async (why) => {
      await page.getByRole('button', { name: 'Cancel' }).click()
      await page.getByText(why).waitFor()
    })
    for (const leave of [
      () => page.getByRole('button', { name: 'Cancel' }).click(),
      () => page.evaluate(() => window.outside({ count: 0, asks: false, looking: false, missed: [] })),
    ]) {
      await signedOut(page)
      await signIn.click()
      await code.waitFor()
      assert.ok(await unsent(page, 'agent_cancel_sign_in'))
      await leave()
      assert.deepEqual(await sent(page, 'agent_cancel_sign_in'), { op: 'agent_cancel_sign_in', machine: 'aa01', attempt: 'sign-in-1' })
      await code.waitFor({ state: 'detached' })
    }
  }))

test('threads found on a computer are offered once, brought in with one press and shown as they arrive', () =>
  withPage(async (page, calls) => {
    const card = page.getByRole('region', { name: 'Threads on your computer' })
    assert.equal(await card.count(), 0)
    await page.evaluate(() => window.outside({ count: 0, asks: false, looking: true, missed: [] }))
    await page.evaluate(() => window.outside({ count: 214, asks: true, looking: false, missed: [] }))
    const looks = (await calls()).filter((c) => c.op === 'look_for_threads')
    assert.equal(looks.length, 1, 'an answer set off another search')
    await card.getByRole('button', { name: 'Not now' }).click()
    await card.getByRole('button').first().click()
    assert.deepEqual(
      (await calls()).filter((c) => c.op !== 'look_for_threads'),
      [
        { op: 'leave_threads', machine: 'aa01' },
        { op: 'bring_threads', machine: 'aa01' },
      ],
    )
    await page.evaluate(() => window.outside({ count: 174, asks: false, looking: false, missed: [], bringing: { done: 40, total: 214 } }))
    const bar = card.getByRole('progressbar')
    assert.equal(await bar.getAttribute('aria-valuenow'), '40')
    await page.evaluate(() => window.outside({ count: 0, asks: false, looking: false, missed: [] }))
    await card.waitFor({ state: 'detached' })
  }))
