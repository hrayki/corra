import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { becomes, refusing, says, sent } from './hub.ts'

declare global {
  interface Window {
    resolveVideo: (result: { supported: boolean }) => void
  }
}

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeHub = path.join(web, 'tests', 'phone', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'phone'),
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

async function withPhone(run: (page: Page) => Promise<void>, query = '') {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true }))
  const page = await context.newPage()
  if (query) await page.clock.install()
  try {
    await page.goto(`${base}tests/phone/index.html${query}`)
    await run(page)
  } finally {
    await context.close()
  }
}

test('the phone panel shows its holder, lets the user take over and sends taps and typing', () =>
  withPhone(async (page) => {
    await page.getByRole('link', { name: 'Mobile push notifications', exact: true }).waitFor({ timeout: 2000 })
    const image = page.locator('img:not(.invisible)')
    await image.waitFor({ timeout: 3000 })
    await image.click()
    await page.keyboard.type('a')
    assert.equal(
      await page.evaluate(() => window.heard.some((c) => c.op === 'phone' && (c.action?.do === 'tap' || c.action?.do === 'text'))),
      false,
    )
    await page.getByRole('button', { name: 'Take over', exact: true }).click()
    await page.getByRole('button', { name: 'Let go', exact: true }).waitFor({ timeout: 2000 })
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone_take_over'))
    await image.click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone' && c.action?.do === 'tap'))
    await page.keyboard.type('a')
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone' && c.action?.do === 'text'))
    await page.evaluate(() => {
      const screen = document.activeElement!
      screen.dispatchEvent(
        new KeyboardEvent('keydown', { key: '@', altKey: true, ctrlKey: true, modifierAltGraph: true, bubbles: true, cancelable: true }),
      )
      const clipboardData = new DataTransfer()
      clipboardData.setData('text/plain', 'sam@example.com')
      screen.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }))
    })
    await page.waitForFunction(() => {
      const typed = window.heard.flatMap((c) => (c.op === 'phone' && c.action?.do === 'text' ? [c.action.text] : []))
      return typed.join(' ') === 'a @ sam@example.com'
    })
    await page.getByRole('button', { name: 'Let go', exact: true }).click()
    await page.getByRole('button', { name: 'Let go', exact: true }).waitFor({ state: 'detached' })
    assert.equal(await page.getByRole('button', { name: 'Take over', exact: true }).count(), 0)
    assert.ok(await page.evaluate(() => window.heard.some((c) => c.op === 'phone_close' || c.op === 'phone_open')))
  }))

test('reconnecting the hub keeps the phone panel watched while it stays open', () =>
  withPhone(async (page) => {
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone_open'))
    await page.evaluate(() => {
      window.heard.length = 0
      window.phoneFixture.setConnection(false)
    })
    await page.getByRole('application').waitFor({ state: 'detached' })
    await page.evaluate(() => window.phoneFixture.setConnection(true))
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.heard.filter((c) => c.op === 'phone_open').length === 1)
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
    assert.equal(await page.evaluate(() => window.heard.filter((c) => c.op === 'phone_open').length), 1)
    assert.equal(await page.evaluate(() => window.heard.filter((c) => c.op === 'phone_close').length), 0)
  }))

test('turning the phone off closes its panel and turning it back on watches again', () =>
  withPhone(async (page) => {
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone_open'))
    await page.evaluate(() => {
      window.heard.length = 0
      window.phoneFixture.setPhoneEnabled(false)
    })
    await page.waitForFunction(() => window.heard.filter((c) => c.op === 'phone_close').length === 1)
    await page.evaluate(() => {
      window.heard.length = 0
      window.phoneFixture.setPhoneEnabled(true)
    })
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.heard.filter((c) => c.op === 'phone_open').length === 1)
    await page.evaluate(() => (window.heard.length = 0))
    await page.evaluate(() => window.phoneFixture.unmount())
    assert.equal(await page.evaluate(() => window.heard.filter((c) => c.op === 'phone_close').length), 1)
  }))

const fakeDecoder = () => {
  class FakeVideoDecoder {
    state = 'unconfigured'
    static isConfigSupported() {
      return new Promise<{ supported: boolean }>((resolve) => {
        window.resolveVideo = resolve
      })
    }
    close() {
      this.state = 'closed'
    }
    configure() {
      this.state = 'configured'
    }
    decode() {}
  }
  Object.defineProperty(window, 'VideoDecoder', { value: FakeVideoDecoder, configurable: true })
}

test('while the screen streams, keys go straight to the phone, and a refused one says why', async () => {
  const page = await browser.newPage({ viewport: { width: 900, height: 900 } })
  await page.addInitScript(fakeDecoder)
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.waitForFunction(() => typeof window.resolveVideo === 'function')
    await page.evaluate(() => window.resolveVideo({ supported: true }))
    await page.getByRole('button', { name: 'Take over', exact: true }).click()
    const home = page.getByRole('button', { name: 'Home', exact: true })
    await refusing(page, 'phone_input', async (why) => {
      await home.click()
      await page.getByText(why).waitFor()
    })
    await home.click()
    assert.deepEqual(await sent(page, 'phone_input'), { op: 'phone_input', input: { kind: 'key', key: 'home' } })
    await page.getByRole('application').focus()
    await page.keyboard.type('a')
    assert.deepEqual(await sent(page, 'phone_input'), { op: 'phone_input', input: { kind: 'text', text: 'a' } })
  } finally {
    await page.close()
  }
})

test('a phone that did not start is asked for again', () =>
  withPhone(async (page) => {
    const status = { enabled: true, user: false, provider: 'agent37', sizes: ['4x8'] }
    await says(page, { t: 'phone_status', status: { ...status, error: 'out of room' } })
    await becomes(page, 'machine', 'm-phone', { status: 'failed' })
    await page.getByText('out of room').waitFor()
    await sent(page, 'phone_open')
    await page.getByRole('button', { name: 'Try again' }).click()
    assert.deepEqual(await sent(page, 'phone_open'), { op: 'phone_open' })
    assert.deepEqual(await sent(page, 'phone_status'), { op: 'phone_status' })
    await becomes(page, 'machine', 'm-phone', { status: 'connected' })
    await page.getByRole('application').waitFor()
  }))

test('closing the phone panel while it starts never opens the phone', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(fakeDecoder)
  const page = await context.newPage()
  await page.clock.install()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.waitForFunction(() => typeof window.resolveVideo === 'function')
    await page.evaluate(() => window.phoneFixture.unmount())
    assert.equal(await page.evaluate(() => window.heard.filter((c) => c.op === 'phone_close').length), 1)
    await page.evaluate(() => {
      window.heard.length = 0
      window.resolveVideo({ supported: true })
    })
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
    await page.clock.runFor(10_000)
    assert.equal(await page.evaluate(() => window.heard.length), 0)
  } finally {
    await context.close()
  }
})

const shots = (page: Page) => page.evaluate(() => window.heard.filter((c) => c.action?.do === 'shot').length)

const shotLands = async (page: Page) => {
  await page.evaluate(() => window.phoneFixture.releaseShot())
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
}

test('closing the phone panel while taking a still stops its polling', () =>
  withPhone(async (page) => {
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'phone' && c.action?.do === 'shot'))
    await page.evaluate(() => window.phoneFixture.unmount())
    await shotLands(page)
    await page.clock.runFor(10_000)
    assert.equal(await shots(page), 1)
  }, '?hold-shot'))

test('a slow connection is asked for the next still only once the last one has landed', () =>
  withPhone(async (page) => {
    const asked = (n: number) => page.waitForFunction((n) => window.heard.filter((c) => c.action?.do === 'shot').length === n, n)
    await asked(1)
    await shotLands(page)
    await page.evaluate(() => window.phoneFixture.holdShot())
    await page.clock.runFor(1600)
    await asked(2)
    await page.clock.runFor(10_000)
    assert.equal(await shots(page), 2)
    await shotLands(page)
    await page.clock.runFor(1600)
    assert.ok((await shots(page)) > 2)
  }, '?hold-shot'))
