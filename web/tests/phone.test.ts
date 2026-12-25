import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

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

test('the phone screen clips inside a rounded frame that keeps the stream shape', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    const image = page.locator('img:not(.invisible)')
    await image.waitFor()
    const frame = await image.evaluate((el) => {
      const f = el.parentElement!
      const s = getComputedStyle(f)
      const r = f.getBoundingClientRect()
      return { overflow: s.overflow, radius: s.borderRadius, ratio: f.style.aspectRatio, shape: r.width / r.height }
    })
    assert.equal(frame.overflow, 'hidden')
    assert.equal(frame.radius, '16px')
    assert.equal(frame.ratio, '360 / 800')
    assert.ok(Math.abs(frame.shape - 360 / 800) < 0.01)
  } finally {
    await context.close()
  }
})

test('the phone panel shows its holder, lets the user take over and sends taps and typing', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.getByText('Held by').waitFor({ timeout: 5000 })
    await page.getByRole('link', { name: 'Mobile push notifications', exact: true }).waitFor({ timeout: 2000 })
    const image = page.locator('img:not(.invisible)')
    await image.waitFor({ timeout: 3000 })
    await image.click()
    await page.keyboard.type('a')
    assert.equal(
      await page.evaluate(() => window.phoneCalls.some((c) => c.op === 'phone' && (c.action?.do === 'tap' || c.action?.do === 'text'))),
      false,
    )
    await page.getByRole('button', { name: 'Take over', exact: true }).click()
    await page.getByText('You hold the phone', { exact: true }).waitFor({ timeout: 2000 })
    await page.getByRole('button', { name: 'Let go', exact: true }).waitFor({ timeout: 2000 })
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone_take_over'))
    await image.click()
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone' && c.action?.do === 'tap'))
    await page.keyboard.type('a')
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone' && c.action?.do === 'text'))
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
      const typed = window.phoneCalls.flatMap((c) => (c.op === 'phone' && c.action?.do === 'text' ? [c.action.text] : []))
      return typed.join(' ') === 'a @ sam@example.com'
    })
    await page.getByRole('button', { name: 'Let go', exact: true }).click()
    await page.getByText('No thread is using the phone', { exact: true }).waitFor({ timeout: 2000 })
    assert.equal(await page.getByRole('button', { name: 'Take over', exact: true }).count(), 0)
    assert.equal(await page.getByRole('button', { name: 'Let go', exact: true }).count(), 0)
    assert.ok(await page.evaluate(() => window.phoneCalls.some((c) => c.op === 'phone_close' || c.op === 'phone_open')))
  } finally {
    await context.close()
  }
})

test('the phone screen is named, shows a focus ring and lets Tab move focus out', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    const screen = page.getByRole('application', { name: /typing goes to the phone/i })
    await screen.waitFor()
    await page.getByRole('button', { name: 'Take over', exact: true }).focus()
    await page.keyboard.press('Tab')
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('role')), 'application')
    const ring = await screen.evaluate((el) => {
      const style = getComputedStyle(el)
      return { outline: style.outlineStyle, width: style.outlineWidth, shadow: style.boxShadow }
    })
    assert.ok(ring.outline !== 'none' || ring.shadow !== 'none', JSON.stringify(ring))
    await page.keyboard.press('Tab')
    assert.notEqual(await page.evaluate(() => document.activeElement?.getAttribute('role')), 'application')
    assert.equal(
      await page.evaluate(() =>
        window.phoneCalls.some(
          (c) =>
            (c.op === 'phone_input' && JSON.stringify(c.input) === '{"kind":"key","key":"tab"}') ||
            (c.op === 'phone' && JSON.stringify(c.action) === '{"do":"key","key":"tab"}'),
        ),
      ),
      false,
    )
  } finally {
    await context.close()
  }
})

test('reconnecting the hub keeps the phone panel watched while it stays open', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone_open'))
    await page.evaluate(() => {
      window.phoneCalls.length = 0
      window.phoneFixture.setConnection(false)
    })
    await page.getByText('The phone runs through a hub').waitFor()
    await page.evaluate(() => window.phoneFixture.setConnection(true))
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.phoneCalls.filter((c) => c.op === 'phone_open').length === 1)
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
    assert.equal(await page.evaluate(() => window.phoneCalls.filter((c) => c.op === 'phone_open').length), 1)
    assert.equal(await page.evaluate(() => window.phoneCalls.filter((c) => c.op === 'phone_close').length), 0)
  } finally {
    await context.close()
  }
})

test('turning the phone off closes its panel and turning it back on watches again', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone_open'))
    await page.evaluate(() => {
      window.phoneCalls.length = 0
      window.phoneFixture.setPhoneEnabled(false)
    })
    await page.getByText('The phone is off').waitFor()
    await page.waitForFunction(() => window.phoneCalls.filter((c) => c.op === 'phone_close').length === 1)
    await page.evaluate(() => {
      window.phoneCalls.length = 0
      window.phoneFixture.setPhoneEnabled(true)
    })
    await page.getByRole('application').waitFor()
    await page.waitForFunction(() => window.phoneCalls.filter((c) => c.op === 'phone_open').length === 1)
    await page.evaluate(() => (window.phoneCalls.length = 0))
    await page.evaluate(() => window.phoneFixture.unmount())
    assert.equal(await page.evaluate(() => window.phoneCalls.filter((c) => c.op === 'phone_close').length), 1)
  } finally {
    await context.close()
  }
})

test('closing the phone panel while it starts never opens the phone', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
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
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html`)
    await page.waitForFunction(() => typeof window.resolveVideo === 'function')
    await page.evaluate(() => window.phoneFixture.unmount())
    assert.equal(await page.evaluate(() => window.phoneCalls.filter((c) => c.op === 'phone_close').length), 1)
    await page.evaluate(() => {
      window.phoneCalls.length = 0
      window.resolveVideo({ supported: true })
    })
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
    assert.equal(await page.evaluate(() => window.phoneCalls.length), 0)
    assert.equal(await page.evaluate(() => window.phoneFixture.pollCount()), 0)
  } finally {
    await context.close()
  }
})

test('closing the phone panel while taking a still stops its polling', async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 900 } })
  await context.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined, configurable: true })
  })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/phone/index.html?hold-shot`)
    await page.waitForFunction(() => window.phoneCalls.some((c) => c.op === 'phone' && c.action?.do === 'shot'))
    await page.evaluate(() => window.phoneFixture.unmount())
    await page.evaluate(() => {
      window.phoneFixture.releaseShot()
    })
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined)))))
    assert.equal(await page.evaluate(() => window.phoneFixture.pollCount()), 0)
  } finally {
    await context.close()
  }
})
