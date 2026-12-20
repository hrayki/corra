import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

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

test('importing prefers an online computer, falls back to an offline one, and never auto-picks a phone', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/import/index.html?machines=online`)
    const from = page.getByRole('button', { name: 'From which machine' })
    await from.waitFor()
    const sessionCalls = () =>
      page.evaluate(() =>
        (window as unknown as { calls: { op: string; machine?: string }[] }).calls.filter((c) => c.op === 'agent_sessions'),
      )
    await page.waitForFunction(() =>
      (window as unknown as { calls: { op: string; machine?: string }[] }).calls.some(
        (c) => c.op === 'agent_sessions' && c.machine === 'm-online',
      ),
    )
    assert.match(await from.innerText(), /Online laptop/)
    assert.deepEqual(
      (await sessionCalls()).map((c) => c.machine),
      ['m-online'],
    )
    await page.goto(`${base}tests/import/index.html?machines=offline`)
    await from.waitFor()
    assert.match(await from.innerText(), /Offline laptop/)
    await page.goto(`${base}tests/import/index.html?machines=phone`)
    await page.getByText('No machine is awake to look on.').waitFor()
    assert.deepEqual(await sessionCalls(), [])
  } finally {
    await context.close()
  }
})

test('an agent signed out on the machine is offered a sign-in, and its sessions list once it is in', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/import/index.html`)
    await page.getByText("isn't signed in on laptop, so Corra can't list its sessions").waitFor()
    await page.getByRole('button', { name: 'Sign in' }).click()
    assert.equal(await page.getByRole('link', { name: 'Open the sign-in page' }).getAttribute('href'), 'https://example.test/sign-in')
    await page.getByPlaceholder('Paste the code here').fill('wrong')
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByText("That sign-in didn't work").waitFor()
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByPlaceholder('Paste the code here').fill('good-code')
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.getByText('Fix the build').waitFor()
    const calls = await page.evaluate(() => (window as unknown as { calls: { op: string }[] }).calls)
    const finished = calls.filter((c) => c.op === 'agent_finish_sign_in')
    assert.deepEqual(finished.at(-1), { op: 'agent_finish_sign_in', machine: 'aa01', attempt: 'sign-in-1', code: 'good-code' })
  } finally {
    await context.close()
  }
})
