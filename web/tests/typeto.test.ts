import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'typeto'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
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

async function withPage(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: new URL(base).origin })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/typeto/index.html`)
    await draft(page).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

const draft = (page: Page) => page.getByPlaceholder('Ask anything')
const reply = (page: Page) => page.getByText('A reply in the thread')
const copy = (page: Page, text: string) => page.evaluate((t) => navigator.clipboard.writeText(t), text)
const paste = (page: Page) => page.keyboard.press('ControlOrMeta+v')
const focused = (field: Locator) => field.evaluate((el) => el === document.activeElement)

test('Ctrl+V with nothing or a button focused pastes into the draft at its caret', () =>
  withPage(async (page) => {
    for (const leave of [() => reply(page).click(), () => page.getByRole('button', { name: 'Rename' }).focus()]) {
      await draft(page).fill('hello world')
      await draft(page).evaluate((ta: HTMLTextAreaElement) => ta.setSelectionRange(5, 5))
      await leave()
      await copy(page, ' there')
      await paste(page)
      assert.equal(await draft(page).inputValue(), 'hello there world')
      assert.ok(await focused(draft(page)))
    }
  }))

test('Ctrl+V with nothing focused never replaces text selected in the draft', () =>
  withPage(async (page) => {
    await draft(page).fill('hello world')
    await draft(page).selectText()
    await reply(page).click()
    await copy(page, '!')
    await paste(page)
    assert.equal(await draft(page).inputValue(), 'hello world!')
  }))

test('a screenshot pasted with nothing focused attaches to the draft', () =>
  withPage(async (page) => {
    await page.evaluate(async () => {
      const canvas = document.createElement('canvas')
      canvas.width = canvas.height = 8
      const png = await new Promise<Blob>((done) => canvas.toBlob((b) => done(b!), 'image/png'))
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })])
    })
    await reply(page).click()
    await paste(page)
    await page.getByRole('button', { name: 'Remove image' }).waitFor()
    assert.equal(await draft(page).inputValue(), '')
  }))

test('typing with nothing focused goes to the end of the draft', () =>
  withPage(async (page) => {
    await draft(page).fill('hello')
    await draft(page).evaluate((ta: HTMLTextAreaElement) => ta.setSelectionRange(0, 0))
    await reply(page).click()
    await page.keyboard.type(' you')
    assert.equal(await draft(page).inputValue(), 'hello you')
  }))

test('Ctrl+V in another field stays there', () =>
  withPage(async (page) => {
    await copy(page, 'mine')
    const terminal = page.getByRole('textbox', { name: 'Terminal input' })
    await terminal.focus()
    await paste(page)
    assert.equal(await terminal.innerText(), 'mine')
    await page.getByRole('button', { name: 'Rename' }).click()
    for (const field of [page.getByLabel('Find a thread'), page.getByLabel('Title')]) {
      await field.focus()
      await paste(page)
      assert.equal(await field.inputValue(), 'mine')
    }
    assert.equal(await draft(page).inputValue(), '')
  }))

test('Ctrl+V with a dialog open leaves the draft alone', () =>
  withPage(async (page) => {
    await page.getByRole('button', { name: 'Rename' }).click()
    await copy(page, 'mine')
    await paste(page)
    assert.equal(await draft(page).inputValue(), '')
    assert.ok(!(await focused(draft(page))))
  }))
