import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { readFileSync } from 'node:fs'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { pack, shelf } from '../tools/pack.ts'
import type { OmarchyTheme } from '../src/lib/omarchy.ts'

const web = path.resolve(import.meta.dirname, '..')
const palettes: Record<string, OmarchyTheme> = JSON.parse(readFileSync(path.join(web, 'tests', 'omarchy', 'palettes.json'), 'utf8'))
const tokyo: OmarchyTheme = { ...palettes['omarchy-4/tokyo-night'], name: 'tokyo-night', font: 'JetBrainsMono Nerd Font', rounding: 0 }
const rose: OmarchyTheme = { ...palettes['omarchy-3/rose-pine'], name: 'rose-pine', rounding: 0 }
const shelved = ['harbor', 'proof'].map((id) => pack(path.join(web, 'tests', 'themes', 'shelf', id)))
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'themes'),
    logLevel: 'error',
    plugins: [shelf(() => shelved)],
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

type Fake = { theme: OmarchyTheme | null; answer: boolean }

const installDesktop = (fake: Fake) => {
  const w = window as unknown as { corraDesktop: unknown; omarchyChanged?: (t: OmarchyTheme | null) => void }
  w.corraDesktop = {
    omarchy: {
      theme: () => (fake.answer ? Promise.resolve(fake.theme) : new Promise(() => {})),
      onTheme: (cb: (t: OmarchyTheme | null) => void) => {
        w.omarchyChanged = cb
        return () => {}
      },
    },
  }
}

async function withDesktop(fake: Fake, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  await page.addInitScript(installDesktop, fake)
  try {
    await page.goto(`${base}tests/themes/index.html`)
    await run(page)
  } finally {
    await context.close()
  }
}

const look = (page: Page) =>
  page.evaluate(() => {
    const root = document.documentElement
    const card = document.querySelector('.border-line.bg-raised')!
    return {
      name: root.dataset.themeName,
      mode: root.dataset.theme,
      bg: getComputedStyle(document.body).backgroundColor,
      corner: getComputedStyle(card).borderTopLeftRadius,
      mono: getComputedStyle(root).getPropertyValue('--font-mono'),
    }
  })

test('on Desktop with Omarchy, Corra wears the Omarchy theme and follows a switch to a light one', async () => {
  await withDesktop({ theme: tokyo, answer: true }, async (page) => {
    await page.waitForFunction(() => document.documentElement.dataset.themeName === 'omarchy')
    const first = await look(page)
    assert.equal(first.mode, 'dark')
    assert.equal(first.bg, 'rgb(26, 27, 38)')
    assert.equal(first.corner, '0px')
    assert.match(first.mono, /^"JetBrainsMono Nerd Font"/)
    assert.equal(await page.getByRole('radio', { name: /Omarchy · Tokyo Night/ }).getAttribute('aria-checked'), 'true')
    assert.equal(await page.getByRole('group', { name: 'Mode' }).count(), 0)

    await page.evaluate((t) => (window as unknown as { omarchyChanged: (t: unknown) => void }).omarchyChanged(t), rose)
    await page.waitForFunction(() => document.documentElement.dataset.theme === 'light')
    const after = await look(page)
    assert.equal(after.bg, 'rgb(250, 244, 237)')
    assert.match(await page.getByRole('radio', { name: /Omarchy/ }).innerText(), /Rose Pine/)
  })
})

test('a theme picked in Settings stays picked, and Omarchy comes back without a flash before Desktop answers', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.addInitScript(installDesktop, { theme: tokyo, answer: true })
    await page.goto(`${base}tests/themes/index.html`)
    await page.waitForFunction(() => document.documentElement.dataset.themeName === 'omarchy')
    await page.getByRole('radio', { name: 'Corra' }).click()
    await page.getByRole('group', { name: 'Mode' }).getByRole('button', { name: 'Dark' }).click()
    await page.reload()
    await page.getByRole('radio', { name: 'Corra' }).waitFor()
    const corra = await look(page)
    assert.equal(corra.name, 'corra')
    assert.equal(corra.mode, 'dark')
    assert.equal(corra.bg, 'rgb(18, 18, 17)')
    assert.equal(corra.corner, '12px')

    await page.getByRole('radio', { name: /Omarchy/ }).click()
    await page.addInitScript(installDesktop, { theme: tokyo, answer: false })
    await page.reload()
    await page.getByRole('radio', { name: /Omarchy/ }).waitFor()
    const cached = await look(page)
    assert.equal(cached.name, 'omarchy')
    assert.equal(cached.bg, 'rgb(26, 27, 38)')
  } finally {
    await context.close()
  }
})
