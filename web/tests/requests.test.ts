import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const ui = path.join(web, 'src', 'ui')
const recordingTransport = path.join(web, 'tests', 'requests', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'requests'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'record-calls',
        enforce: 'pre',
        resolveId: (source, importer) => (source === '../lib/transport' && importer?.startsWith(ui) ? recordingTransport : null),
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

async function withPage(run: (page: Page) => Promise<void>, { access = false } = {}) {
  const context = await browser.newContext(access ? { viewport: { width: 390, height: 844 }, hasTouch: true } : {})
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/requests/index.html${access ? '?access' : ''}`)
    await page.getByRole('button', { name: 'Deny' }).waitFor()
    await active(page)
    await run(page)
  } finally {
    await context.close()
  }
}

const active = (page: Page) =>
  page.waitForFunction(() => {
    const card = document.querySelector('[data-request]')
    return !!card && !card.querySelector('[data-waits]')
  })

const button = (page: Page, name: string) => page.getByRole('button', { name })

async function middle(target: Locator) {
  const box = (await target.boundingBox())!
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 }
}

const sent = (page: Page) => page.evaluate(() => (window as unknown as { calls: { response: unknown }[] }).calls.map((c) => c.response))

async function tap(page: Page, name: string) {
  const { x, y } = await middle(button(page, name))
  await page.touchscreen.tap(x, y)
}

test('Enter with nothing focused allows once and Escape denies', async () => {
  await withPage(async (page) => {
    assert.equal(await page.locator('[data-request] button').count(), 2)
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [{ type: 'allow', always: false }])
  })
  await withPage(async (page) => {
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  })
})

test('Enter on the focused Deny button denies', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Deny' }).focus()
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('Escape denies from a focused link while Enter leaves it to the link', () =>
  withPage(async (page) => {
    await page.getByRole('link', { name: 'Thread 1' }).focus()
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [])
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('Escape closes an open menu without denying, and the next Escape denies', () =>
  withPage(async (page) => {
    for (const open of [
      () => page.getByRole('button', { name: 'Thread actions' }).click(),
      () => page.getByText('A reply in the thread').click({ button: 'right' }),
    ]) {
      await open()
      await page.getByRole('menu').waitFor()
      await page.keyboard.press('Escape')
      assert.equal(await page.getByRole('menu').count(), 0)
      assert.deepEqual(await sent(page), [])
    }
    await page.keyboard.press('Escape')
    assert.deepEqual(await sent(page), [{ type: 'deny' }])
  }))

test('a second tap never lands on what a new card put under the finger', () =>
  withPage(
    async (page) => {
      const finger = await middle(button(page, 'Allow once'))
      await page.touchscreen.tap(finger.x, finger.y)
      await page.evaluate(() => window.showAccess())
      for (const name of ['Allow for 2 hours', 'Always for this project']) {
        const there = await middle(button(page, name))
        await page.evaluate((by) => window.push(document.querySelector('[data-space]')!.clientHeight + by), finger.y - there.y)
        await page.touchscreen.tap(finger.x, finger.y)
      }
      assert.deepEqual(await sent(page), [{ type: 'allow', always: false }])
    },
    { access: true },
  ))

test('a press that began before the card was still for a while never counts, however long it lasts', () =>
  withPage(
    async (page) => {
      await page.evaluate(() => window.showAccess())
      const { x, y } = await middle(button(page, 'Allow for 2 hours'))
      await page.mouse.move(x, y)
      await page.mouse.down()
      await active(page)
      await page.mouse.up()
      assert.deepEqual(await sent(page), [])
      await page.mouse.down()
      await page.mouse.up()
      assert.deepEqual(await sent(page), [{ type: 'allow', always: false }])
    },
    { access: true },
  ))

test('a card that keeps moving, or was just uncovered, takes no answer', () =>
  withPage(
    async (page) => {
      await page.evaluate(() => window.push(310))
      await button(page, 'Allow once').dispatchEvent('click')
      assert.deepEqual(await sent(page), [])
      await active(page)
      await page.evaluate(() => {
        const cover = document.createElement('div')
        cover.style.cssText = 'position:fixed;inset:0;z-index:99'
        cover.id = 'cover'
        document.body.append(cover)
      })
      await page.waitForSelector('[data-waits]')
      await page.evaluate(() => document.getElementById('cover')!.remove())
      await tap(page, 'Allow once')
      assert.deepEqual(await sent(page), [])
      await active(page)
      await tap(page, 'Allow once')
      assert.equal((await sent(page)).length, 1)
    },
    { access: true },
  ))

test('a long card is allowed only once every name in it was on screen', async () => {
  const context = await browser.newContext({ viewport: { width: 390, height: 660 }, hasTouch: true })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/requests/index.html?long`)
    const allow = button(page, 'Allow for 24 hours')
    await allow.waitFor()
    const toEnd = () => page.locator('[data-scroller]').evaluate((el) => (el.scrollTop = el.scrollHeight))
    await toEnd()
    const opened = await page.evaluate(() => performance.now())
    await page.waitForFunction((from) => performance.now() > from + 1500, opened)
    await tap(page, 'Allow for 24 hours')
    assert.deepEqual(await sent(page), [])
    await page.getByText('SECRET_4').waitFor()
    await page.waitForFunction(() => {
      const r = [...document.querySelectorAll('li')].find((l) => l.textContent?.includes('SECRET_4'))!.getBoundingClientRect()
      return r.top >= 0 && r.bottom < 440
    })
    const shown = await page.evaluate(() => performance.now())
    await page.waitForFunction((from) => performance.now() > from + 700, shown)
    await toEnd()
    await active(page)
    await tap(page, 'Allow for 24 hours')
    assert.deepEqual(await sent(page), [{ type: 'allow', always: false }])
  } finally {
    await context.close()
  }
})

test('No and the first step of Always work at once', () =>
  withPage(
    async (page) => {
      await page.evaluate(() => window.showAccess())
      await tap(page, 'Always for this project')
      await tap(page, 'Back')
      await tap(page, 'No')
      assert.deepEqual(await sent(page), [{ type: 'deny' }])
    },
    { access: true },
  ))

test('attaching something for good is asked once more, with a way back', () =>
  withPage(
    async (page) => {
      await page.evaluate(() => window.showAccess())
      await active(page)
      await tap(page, 'Always for this project')
      await tap(page, 'Attach for good')
      assert.deepEqual(await sent(page), [])
      await active(page)
      await tap(page, 'Back')
      await active(page)
      await tap(page, 'Always for this project')
      await active(page)
      await tap(page, 'Attach for good')
      assert.deepEqual(await sent(page), [{ type: 'allow', always: true }])
    },
    { access: true },
  ))

test('a flood of statuses leaves End now and a waiting card where they are', () =>
  withPage(
    async (page) => {
      await page.evaluate(() => {
        window.showAccess()
        window.flood()
      })
      await button(page, 'Always for this project').waitFor()
      await active(page)
      await tap(page, 'Allowed for now')
      await button(page, 'End now').waitFor()
      const { x, y } = await middle(button(page, 'End now'))
      await page.mouse.move(x, y)
      await page.mouse.down()
      const told = await page.evaluate(() => window.told)
      await page.waitForFunction((before) => window.told > before + 5, told)
      await page.mouse.up()
      const calls = await page.evaluate(() => (window as unknown as { calls: { op: string; request: string }[] }).calls)
      assert.deepEqual(calls, [{ op: 'end_access', thread: 't1', request: 'hub-9' }])
    },
    { access: true },
  ))

async function withQuestions(run: (page: Page, other: (nth: number) => Locator) => Promise<void>, touch = false) {
  const context = await browser.newContext(touch ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true } : {})
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/requests/index.html?questions`)
    const other = (nth: number) => page.getByPlaceholder('Something else').nth(nth)
    await other(1).waitFor()
    await run(page, other)
  } finally {
    await context.close()
  }
}

test('Enter in Something else goes to the question still open, and answers once none is', () =>
  withQuestions(async (page, other) => {
    await page.getByRole('checkbox', { name: 'Build' }).check()
    await other(1).fill('Types')
    await page.keyboard.press('Shift+Enter')
    await page.keyboard.type('and links')
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [])
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Tabs')
    await other(0).fill('A list')
    await page.keyboard.press('Enter')
    assert.deepEqual(await sent(page), [{ type: 'answers', answers: [['A list'], ['Build', 'Types\nand links']] }])
  }))

test('on a touch screen Enter in Something else starts a new line', () =>
  withQuestions(async (page, other) => {
    await page.getByRole('checkbox', { name: 'Lint' }).check()
    await other(0).fill('A list')
    await page.keyboard.press('Enter')
    assert.equal(await other(0).inputValue(), 'A list\n')
    assert.deepEqual(await sent(page), [])
  }, true))
