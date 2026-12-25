import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'usagePopover'),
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

test('the usage popover shows agents with threads or errors and hides unused ones', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/usagePopover/index.html`)
    await page.getByRole('button', { name: 'Usage limits', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Usage limits' })
    await dialog.waitFor()
    await dialog.locator('section').first().waitFor()
    const text = await dialog.innerText()
    assert.match(text, /Codex/)
    assert.match(text, /No live limit readings available yet/)
    assert.ok(!text.includes('Sign in with ChatGPT in Settings'))
    assert.match(text, /Antigravity/)
    assert.match(text, /Antigravity usage check failed/)
    assert.ok(!text.includes('Claude'))
    assert.ok(!text.includes('OpenCode'))
  } finally {
    await context.close()
  }
})

test('the usage popover prompts for ChatGPT sign-in only once it knows Codex is signed out', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/usagePopover/index.html?chatgpt=signed_out`)
    await page.getByRole('button', { name: 'Usage limits', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Usage limits' })
    await dialog.waitFor()
    await dialog.locator('section').first().waitFor()
    const text = await dialog.innerText()
    assert.match(text, /Sign in with ChatGPT in Settings › Accounts to see Codex limits here/)
  } finally {
    await context.close()
  }
})

test('each usage bar marks how much of its time has passed', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/usagePopover/index.html?timed`)
    await page.getByRole('button', { name: 'Usage limits', exact: true }).click()
    const marks = page.getByRole('dialog', { name: 'Usage limits' }).locator('[data-passed]')
    await marks.nth(1).waitFor()
    const places = await marks.evaluateAll((els) =>
      els.map((el) => {
        const [mark, bar] = [el.getBoundingClientRect(), el.parentElement!.getBoundingClientRect()]
        return Math.round(((mark.x + mark.width / 2 - bar.x) / bar.width) * 100)
      }),
    )
    assert.deepEqual(places, [80, 50])
  } finally {
    await context.close()
  }
})
