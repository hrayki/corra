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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'settings7e'),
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

async function fixturePage() {
  const context = await browser.newContext()
  const page = await context.newPage()
  await page.goto(`${base}tests/settings7e/index.html`)
  await page.getByRole('button', { name: 'Test menu' }).waitFor({ timeout: 5000 })
  return { context, page }
}

const activeLabel = (page: Awaited<ReturnType<typeof fixturePage>>['page']) =>
  page.evaluate(() => document.activeElement?.textContent?.trim() ?? '')

async function waitActive(page: Awaited<ReturnType<typeof fixturePage>>['page'], text: string) {
  await page.waitForFunction((t) => document.activeElement?.textContent?.trim() === t, text, { timeout: 3000 })
}

test('agent37 renders its own mark, not the generic cloud', async () => {
  const { context, page } = await fixturePage()
  try {
    const d = await page.locator('[data-provider="agent37"] svg path').first().getAttribute('d')
    assert.ok(d?.startsWith('M2 3h9v3.4H2z'), `agent37 path: ${d}`)
    const mono = await page.locator('[data-provider="agent37-mono"] svg path').first()
    assert.equal(await mono.getAttribute('fill'), 'currentColor')
    const modal = await page.locator('[data-provider="modal"] svg path').first().getAttribute('d')
    assert.notEqual(modal, d)
    assert.ok((await page.locator('[data-provider="unknown"] svg').count()) >= 1)
  } finally {
    await context.close()
  }
})

test('menus navigate with arrows, Home and End, skip disabled, and close on Escape', async () => {
  const { context, page } = await fixturePage()
  try {
    const trigger = page.getByRole('button', { name: 'Test menu' })
    assert.equal(await page.getByRole('menuitem').count(), 0)
    await trigger.focus()
    await page.keyboard.press('ArrowDown')
    await waitActive(page, 'Alpha')
    await page.keyboard.press('ArrowDown')
    await waitActive(page, 'Gamma')
    await page.keyboard.press('ArrowUp')
    await waitActive(page, 'Alpha')
    await page.keyboard.press('End')
    await waitActive(page, 'Gamma')
    await page.keyboard.press('Home')
    await waitActive(page, 'Alpha')
    await page.keyboard.press('End')
    await page.keyboard.press('Enter')
    await page.getByLabel('Picked').getByText('gamma').waitFor({ timeout: 3000 })
    assert.equal(await page.getByRole('menuitem').count(), 0)
    await page.keyboard.press('ArrowDown')
    await waitActive(page, 'Alpha')
    await page.keyboard.press('Escape')
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Test menu', undefined, {
      timeout: 3000,
    })
    assert.equal(await page.getByRole('menuitem').count(), 0)
  } finally {
    await context.close()
  }
})

test('context menus navigate with arrows, wrap, and return focus on select', async () => {
  const { context, page } = await fixturePage()
  try {
    await page.getByRole('button', { name: 'Context target' }).click()
    await waitActive(page, 'Ctx alpha')
    await page.keyboard.press('ArrowDown')
    await waitActive(page, 'Ctx gamma')
    await page.keyboard.press('ArrowDown')
    await waitActive(page, 'Ctx alpha')
    await page.keyboard.press('Enter')
    await page.getByLabel('Picked').getByText('ctx-alpha').waitFor({ timeout: 3000 })
    assert.equal(await activeLabel(page), 'Context')
  } finally {
    await context.close()
  }
})

test('the command palette finds settings sections and goes to them', async () => {
  const { context, page } = await fixturePage()
  try {
    await page.evaluate(() => window.palette7e.open())
    const box = page.getByRole('combobox', { name: 'Find a thread, message, project or action' })
    await box.waitFor({ timeout: 3000 })
    await box.fill('machines')
    await page
      .getByRole('option', { name: /Machines/ })
      .first()
      .click()
    await page.waitForFunction(() => location.hash === '#/settings/machines', undefined, { timeout: 3000 })
    await page.evaluate(() => window.palette7e.open())
    await box.waitFor({ timeout: 3000 })
    await box.fill('settings skills')
    await page
      .getByRole('option', { name: /Skills/ })
      .first()
      .click()
    await page.waitForFunction(() => location.hash === '#/settings/agents', undefined, { timeout: 3000 })
    await page.evaluate(() => window.palette7e.open())
    await box.waitFor({ timeout: 3000 })
    await box.fill('usage')
    await page.getByRole('option', { name: /Usage/ }).first().click()
    await page.waitForFunction(() => location.hash === '#/usage', undefined, { timeout: 3000 })
  } finally {
    await context.close()
  }
})
