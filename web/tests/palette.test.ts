import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { sent, unsent } from './hub.ts'
import type { SearchHit } from '../src/proto/SearchHit.ts'
import type { Searched } from '../src/proto/Searched.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'palette', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'palette'),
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

async function withPalette(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext({ viewport: { width: 1326, height: 644 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/palette/index.html`)
    await page.getByRole('dialog', { name: 'Quick switcher' }).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

const hit = (seq: number, text: string, marked: string): SearchHit => {
  const [before, after] = text.split(marked)
  return {
    seq,
    ts: 1_700_000_000_000,
    who: 'agent',
    context: [
      { text: before, marked: false },
      { text: marked, marked: true },
      { text: after, marked: false },
    ],
  }
}

const field = (page: Page) => page.getByRole('combobox')
const answer = (page: Page, query: string, found: Searched) => page.evaluate(([q, f]) => window.answer(q, f), [query, found] as const)
const asked = (page: Page, query: string) =>
  page.waitForFunction((q) => window.heard.some((c) => c.op === 'search' && c.query === q), query)
const rows = (page: Page) =>
  page.locator('[data-entry]').evaluateAll((els) => els.map((el) => `${el.getAttribute('data-entry')} ${el.getBoundingClientRect().top}`))

test('messages arrive below the titles without moving them, and a late answer to older words is dropped', () =>
  withPalette(async (page) => {
    await field(page).fill('back')
    await asked(page, 'back')
    const titles = await rows(page)
    assert.ok(titles[0].startsWith('t:a '), `the thread named after it should come first: ${titles}`)
    await field(page).fill('backup')
    await answer(page, 'back', { threads: [{ thread: 'c', hits: [hit(1, 'We go back home', 'back')] }] })
    await asked(page, 'backup')
    assert.deepEqual(await rows(page), titles, 'an answer to words no longer in the field was shown')
    await answer(page, 'backup', { threads: [{ thread: 'b', hits: [hit(8, 'The backup is large.', 'backup')] }] })
    await page.locator('[data-entry="m:b:8"]').waitFor()
    assert.deepEqual((await rows(page)).slice(0, titles.length), titles, 'messages moved the titles')
    await field(page).fill('backups')
    await asked(page, 'backups')
    assert.ok(await page.locator('[data-entry="m:b:8"]').isVisible(), 'the last messages should stay until new ones come')
  }))

test('Enter on a message opens its thread at the words that were found', () =>
  withPalette(async (page) => {
    await field(page).fill('restore')
    await asked(page, 'restore')
    const found = hit(8, 'We restore the backup from the bucket.', 'restore')
    found.context = [
      { text: 'We ', marked: false },
      { text: 'restore', marked: true },
      { text: ' the ', marked: false },
      { text: 'backup', marked: true },
      { text: ' from the bucket.', marked: false },
    ]
    await answer(page, 'restore', { threads: [{ thread: 'b', hits: [found] }] })
    await page.locator('[data-entry="m:b:8"]').waitFor()
    await field(page).press('Enter')
    const spot = await page.waitForFunction(() => {
      const ranges = [...(CSS.highlights.get('corra-find-now') ?? [])] as Range[]
      const at = ranges[0]?.getBoundingClientRect()
      if (!at || at.top < 60 || at.bottom > innerHeight - 100) return null
      return ranges.map((r) => `${r} in ${r.startContainer.parentElement?.closest('p')?.textContent}`)
    })
    assert.deepEqual(await spot.jsonValue(), [
      'restore in We restore the backup from the bucket.',
      'backup in We restore the backup from the bucket.',
    ])
    await page.keyboard.press('Escape')
    assert.equal(await page.evaluate(() => CSS.highlights.has('corra-find-now')), false)
  }))

test('Enter before the answer to what is typed waits for it, and opens nothing of the last one', () =>
  withPalette(async (page) => {
    await field(page).fill('restore')
    await asked(page, 'restore')
    await answer(page, 'restore', { threads: [{ thread: 'b', hits: [hit(8, 'We restore it.', 'restore')] }] })
    await page.locator('[data-entry="m:b:8"]').waitFor()
    await field(page).fill('garden')
    await asked(page, 'garden')
    await field(page).press('Enter')
    assert.ok(await page.locator('[data-entry="m:b:8"]').isVisible(), 'the rows should stay')
    assert.equal(await page.evaluate(() => location.hash), '#/')
    await answer(page, 'garden', { threads: [{ thread: 'c', hits: [hit(1, 'The garden gate', 'garden')] }] })
    await page.waitForFunction(() => location.hash === '#/t/c')
  }))

test('keys typed while the switcher loads reach search', async () => {
  const page = await browser.newPage()
  try {
    await page.route('**/CommandPalette.tsx*', async (route) => {
      await page.keyboard.type('backup')
      await route.continue()
    })
    await page.goto(`${base}tests/palette/index.html`)
    assert.equal(await field(page).inputValue(), 'backup')
  } finally {
    await page.close()
  }
})

test('Tab stays in the switcher, and Escape gives the draft back its caret', () =>
  withPalette(async (page) => {
    await page.keyboard.press('Escape')
    await page.evaluate(() => (location.hash = '#/t/b'))
    const draft = page.locator('[data-composer]')
    await draft.fill('look into it')
    await draft.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(4, 4))
    await page.evaluate(() => window.openSwitcher())
    await page.waitForFunction(() => document.activeElement?.getAttribute('role') === 'combobox')
    for (const key of ['Tab', 'Tab', 'Shift+Tab']) {
      await page.keyboard.press(key)
      assert.ok(await page.evaluate(() => !!document.activeElement?.closest('[role="dialog"]')))
    }
    await page.keyboard.press('Escape')
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer]'))
    await page.keyboard.type(' again')
    assert.equal(await draft.inputValue(), 'look again into it')
  }))

test('on a phone, the quick switcher has a 44 px close button in place of Esc', async () => {
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 } })
  try {
    const page = await phone.newPage()
    await page.goto(`${base}tests/palette/index.html`)
    await page.getByRole('dialog', { name: 'Quick switcher' }).waitFor()
    const close = page.getByRole('button', { name: 'Close' })
    await close.waitFor({ timeout: 2000 })
    const box = await close.boundingBox()
    assert.ok(box && box.width >= 44 && box.height >= 44, `close button was ${JSON.stringify(box)}`)
    assert.equal(await page.locator('[role="dialog"] kbd').isVisible(), false)
    await close.click()
    await page.getByRole('dialog', { name: 'Quick switcher' }).waitFor({ state: 'detached' })
  } finally {
    await phone.close()
  }
  await withPalette(async (page) => {
    assert.equal(await page.locator('[role="dialog"] kbd').isVisible(), true)
    assert.equal(await page.getByRole('button', { name: 'Close' }).isVisible(), false)
  })
})

test('the thread you leave is followed a little longer, in case you come back, and then let go', async () => {
  const page = await browser.newPage()
  await page.clock.install()
  try {
    await page.goto(`${base}tests/palette/index.html#/t/a`)
    assert.equal((await sent(page, 'subscribe')).thread, 'a')
    await page.evaluate(() => (location.hash = '#/t/b'))
    assert.equal((await sent(page, 'subscribe')).thread, 'b')
    await page.clock.runFor(20_000)
    assert.ok(await unsent(page, 'unsubscribe'))
    await page.clock.runFor(20_000)
    assert.deepEqual(await sent(page, 'unsubscribe'), { op: 'unsubscribe', thread: 'a' })
    assert.ok(await unsent(page, 'unsubscribe'), 'the open thread was let go')
  } finally {
    await page.close()
  }
})
