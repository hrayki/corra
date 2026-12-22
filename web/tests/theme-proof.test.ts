import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

declare global {
  interface Window {
    proofFixture: {
      openRename(): void
      openPalette(): void
    }
  }
}

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'theme-proof'),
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

const css = (page: Page, selector: string, prop: string, pseudo?: string) =>
  page
    .locator(selector)
    .first()
    .evaluate((el, arg) => getComputedStyle(el, arg.pseudo ?? null).getPropertyValue(arg.prop), { prop, pseudo })

const waitCss = (page: Page, selector: string, prop: string, expected: string, pseudo?: string) =>
  page.waitForFunction(
    (arg) => {
      const el = document.querySelector(arg.selector)
      return !!el && getComputedStyle(el, arg.pseudo ?? null).getPropertyValue(arg.prop) === arg.expected
    },
    { selector, prop, expected, pseudo },
  )

test('a proof theme sets every region value, a wallpaper and glass', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/themes/proof.html`)
    await page.locator('[data-ui="sidebar"]').first().waitFor()
    await page.locator('[data-ui="timeline"]').first().waitFor()
    await page.locator('[data-ui="user-message"]').first().waitFor()
    await page.locator('[data-ui="agent-message"]').first().waitFor()
    await page.locator('[data-ui="tool-call"]').first().waitFor()
    await page.locator('[data-ui="agent-message"] [data-ui="code-block"]').first().waitFor()
    assert.equal(await page.evaluate(() => document.documentElement.dataset.themeName), 'proof')
    assert.ok((await page.locator('[data-ui="button"]').count()) > 0)
    assert.ok((await page.locator('[data-ui="input"]').count()) > 0)

    assert.equal(await css(page, '[data-swatch]', 'background-color'), 'rgb(11, 18, 32)')
    assert.equal(await css(page, '[data-ui="sidebar"]', 'background-color'), 'rgb(13, 27, 46)')
    assert.equal(await css(page, '[data-ui="sidebar-wallpaper"]', 'opacity', '::after'), '0.8')
    assert.equal(await css(page, '[data-ui="sidebar-wallpaper"]', 'background-color', '::after'), 'rgb(13, 27, 46)')
    assert.match(await css(page, '[data-ui="sidebar-wallpaper"]', 'background-image'), /linear-gradient/)
    assert.equal(await css(page, '[data-ui="sidebar"] section', 'border-top-color'), 'rgb(51, 81, 112)')
    assert.equal(await css(page, '[data-ui="header"]', 'background-color'), 'rgb(10, 21, 36)')
    assert.equal(await css(page, '[data-ui="header"]', 'border-bottom-color'), 'rgb(51, 81, 112)')
    assert.equal(await css(page, '[data-ui="chat"]', 'background-color'), 'rgb(16, 32, 51)')
    assert.equal(await css(page, '[data-ui="chat-wallpaper"]', 'opacity', '::after'), '0.8')
    assert.equal(await css(page, '[data-ui="chat-wallpaper"]', 'background-color', '::after'), 'rgb(16, 32, 51)')
    assert.match(await css(page, '[data-ui="chat-wallpaper"]', 'background-image'), /art\.svg/)
    assert.equal(await css(page, '[data-ui="composer"]', 'background-color'), 'rgb(22, 43, 69)')
    assert.equal(await css(page, '[data-ui="composer"]', 'border-bottom-color'), 'rgb(62, 100, 136)')
    assert.equal(await css(page, '[data-ui="user-message"]', 'background-color'), 'rgb(29, 63, 99)')
    assert.equal(await css(page, '[data-ui="user-message"]', 'color'), 'rgb(248, 251, 255)')
    assert.equal(await css(page, '[data-ui="agent-message"]', 'background-color'), 'rgb(19, 40, 63)')
    assert.equal(await css(page, '[data-ui="agent-message"]', 'padding-top'), '10px')
    assert.equal(await css(page, '[data-ui="agent-message"] [data-ui="code-block"]', 'background-color'), 'rgb(8, 17, 29)')

    const selected = page.locator('[data-ui="thread-row"][data-selected="true"]')
    await selected.waitFor()
    assert.equal(await css(page, '[data-ui="thread-row"][data-selected="true"]', 'background-color'), 'rgb(34, 73, 111)')
    const rowColors = await selected.evaluate((el) => {
      const [title, meta] = [...el.querySelectorAll(':scope > span')].slice(-2)
      return { title: getComputedStyle(title!).color, meta: getComputedStyle(meta!).color }
    })
    assert.deepEqual(rowColors, { title: 'rgb(244, 247, 251)', meta: 'rgb(194, 209, 227)' })
    const other = page.locator('[data-ui="thread-row"]:not([data-selected="true"])').first()
    await other.waitFor()
    await other.hover()
    await waitCss(page, '[data-ui="thread-row"]:not([data-selected="true"])', 'background-color', 'rgb(23, 48, 77)')

    await page.locator('[data-ui="composer"] textarea').focus()
    await waitCss(page, '[data-ui="composer"]', 'border-bottom-color', 'rgb(255, 180, 84)')
    assert.equal(await css(page, '[data-ui="composer"]', 'backdrop-filter'), 'blur(14px)')

    const scroll = await page.locator('[data-ui="timeline"]').evaluate((el) => {
      const scroller = el.querySelector<HTMLElement>('.overflow-y-auto')
      const layer = el.querySelector<HTMLElement>('[data-ui="chat-wallpaper"]')
      if (!scroller || !layer) return null
      const beforeTop = scroller.scrollTop
      const beforeLayer = layer.getBoundingClientRect().top
      scroller.scrollTop = beforeTop > 0 ? 0 : 120
      const afterLayer = layer.getBoundingClientRect().top
      return {
        scrollable: scroller.scrollHeight > scroller.clientHeight,
        moved: scroller.scrollTop !== beforeTop,
        fixed: Math.abs(beforeLayer - afterLayer) < 1,
        outside: !scroller.contains(layer),
      }
    })
    assert.deepEqual(scroll, { scrollable: true, moved: true, fixed: true, outside: true })

    const wallpaper = page.locator('[data-ui="sidebar-wallpaper"]')
    assert.equal(await wallpaper.evaluate((el) => getComputedStyle(el).animationDuration), '12s')
    assert.equal(await css(page, '[data-ui="sidebar"]', 'backdrop-filter'), 'none')

    await page.getByRole('button', { name: 'Proof menu' }).click()
    const menu = page.locator('[role="menu"][data-ui="menu"]')
    await menu.waitFor()
    assert.equal(await css(page, '[role="menu"][data-ui="menu"]', 'background-color'), 'rgb(20, 41, 67)')
    assert.equal(await css(page, '[role="menu"][data-ui="menu"]', 'backdrop-filter'), 'blur(14px)')
    await page.keyboard.press('Escape')
    await menu.waitFor({ state: 'detached' })

    await page.evaluate(() => window.proofFixture.openRename())
    const dialog = page.locator('[role="dialog"][data-ui="dialog"]')
    await dialog.waitFor()
    assert.equal(await css(page, '[role="dialog"][data-ui="dialog"]', 'background-color'), 'rgb(26, 48, 77)')
    assert.equal(await css(page, '[role="dialog"][data-ui="dialog"]', 'backdrop-filter'), 'blur(14px)')
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })

    await page.evaluate(() => window.proofFixture.openPalette())
    const palette = page.locator('[data-ui="command-palette"]')
    await palette.waitFor()
    assert.equal(await css(page, '[data-ui="command-palette"]', 'background-color'), 'rgb(26, 48, 77)')
    assert.equal(await css(page, '[data-ui="command-palette"]', 'backdrop-filter'), 'blur(14px)')
    await page.keyboard.press('Escape')
    await palette.waitFor({ state: 'detached' })

    await page.setViewportSize({ width: 390, height: 844 })
    await waitCss(page, '[data-ui="sidebar"]', 'backdrop-filter', 'blur(14px)')

    await page.emulateMedia({ reducedMotion: 'reduce' })
    await page.waitForFunction(() => getComputedStyle(document.documentElement).getPropertyValue('--motion').trim() === '0')
    assert.equal(await wallpaper.evaluate((el) => getComputedStyle(el).animationDuration), '0s')
    const durations = await page.locator('[data-ui="composer"]').evaluate((el) =>
      getComputedStyle(el)
        .getPropertyValue('transition-duration')
        .split(',')
        .map((d) => d.trim()),
    )
    assert.ok(durations.every((d) => d === '0s'))
  } finally {
    await context.close()
  }
})
