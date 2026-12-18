import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { readFileSync } from 'node:fs'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { contrast, type OmarchyTheme } from '../src/lib/omarchy.ts'

const web = path.resolve(import.meta.dirname, '..')
const palettes: Record<string, OmarchyTheme> = JSON.parse(readFileSync(path.join(web, 'tests', 'omarchy', 'palettes.json'), 'utf8'))
const tokyo: OmarchyTheme = { ...palettes['omarchy-4/tokyo-night'], name: 'tokyo-night', font: 'JetBrainsMono Nerd Font', rounding: 0 }
const rose: OmarchyTheme = { ...palettes['omarchy-3/rose-pine'], name: 'rose-pine', rounding: 0 }
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'themes'),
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

const SURFACES = ['--bg', '--panel', '--raised']
const STATUS = ['--accent', '--ok', '--warn', '--bad', '--done']

const colours = (page: Page) =>
  page.evaluate(
    (names) => {
      const css = getComputedStyle(document.documentElement)
      const probe = document.createElement('span')
      document.body.append(probe)
      const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!
      const rgba = (name: string) => {
        probe.style.color = css.getPropertyValue(name)
        ctx.clearRect(0, 0, 1, 1)
        ctx.fillStyle = getComputedStyle(probe).color
        ctx.fillRect(0, 0, 1, 1)
        return [...ctx.getImageData(0, 0, 1, 1).data]
      }
      const read = Object.fromEntries(names.map((n) => [n, rgba(n)]))
      probe.remove()
      return { name: document.documentElement.dataset.themeName, mode: document.documentElement.dataset.theme, read }
    },
    [...SURFACES, ...STATUS, '--ink', '--mute', '--selection'],
  )

const hex = (c: number[]) =>
  '#' +
  c
    .slice(0, 3)
    .map((x) => Math.round(x).toString(16).padStart(2, '0'))
    .join('')

const over = (top: number[], under: number[]) => top.slice(0, 3).map((x, i) => (x * top[3] + under[i] * (255 - top[3])) / 255)

test('every theme keeps its text, status colours and selected text readable in each of its modes', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/themes/index.html`)
    await page.getByRole('radio', { name: 'Corra' }).waitFor()
    const themes = (await page.getByRole('radio').allInnerTexts()).map((t) => t.trim())
    assert.ok(themes.includes('Corra'), `the picker doesn't list Corra: ${themes.join(', ')}`)
    for (const theme of themes) {
      await page.getByRole('radio', { name: theme, exact: true }).click()
      const mode = page.getByRole('group', { name: 'Mode' })
      for (const pick of (await mode.count()) ? ['Light', 'Dark'] : [null]) {
        if (pick) await mode.getByRole('button', { name: pick }).click()
        const { name, mode: shown, read } = await colours(page)
        const where = `${name} ${shown}`
        if (pick) assert.equal(shown, pick.toLowerCase())
        for (const surface of SURFACES) {
          const under = hex(read[surface])
          assert.ok(contrast(hex(read['--ink']), under) >= 7, `${where}: text is hard to read on ${surface}`)
          assert.ok(contrast(hex(read['--mute']), under) >= 4.5, `${where}: secondary text is hard to read on ${surface}`)
          for (const status of STATUS)
            assert.ok(contrast(hex(read[status]), under) >= 3, `${where}: ${status} is hard to see on ${surface}`)
        }
        const selected = hex(over(read['--selection'], read['--bg']))
        assert.ok(contrast(hex(read['--ink']), selected) >= 3, `${where}: selected text is hard to read`)
      }
    }
  } finally {
    await context.close()
  }
})
