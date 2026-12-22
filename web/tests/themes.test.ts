import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { readFileSync } from 'node:fs'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { pack, shelf } from '../tools/pack.ts'
import { contrast, type OmarchyTheme } from '../src/lib/omarchy.ts'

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

const wear = async (page: Page, name: string) => {
  await page.getByRole('radio', { name, exact: true }).click()
  await page.waitForFunction((id) => document.documentElement.dataset.themeName === id, name.toLowerCase())
}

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
    [...SURFACES, ...STATUS, '--ink', '--mute', '--faint', '--selection'],
  )

const swatchColours = (page: Page) =>
  page.evaluate(() => {
    const checked = document.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')
    const swatch = checked?.querySelector<HTMLElement>('[data-swatch]')
    if (!swatch) throw new Error('the picked theme has no swatch')
    const css = getComputedStyle(document.documentElement)
    const probe = document.createElement('span')
    document.body.append(probe)
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!
    const rgba = (color: string) => {
      probe.style.color = ''
      probe.style.color = color
      ctx.clearRect(0, 0, 1, 1)
      ctx.fillStyle = getComputedStyle(probe).color
      ctx.fillRect(0, 0, 1, 1)
      return [...ctx.getImageData(0, 0, 1, 1).data]
    }
    const part = (name: string) => {
      const el = swatch.querySelector<HTMLElement>(`[data-swatch-${name}]`)
      if (!el) throw new Error(`the swatch has no ${name}`)
      return getComputedStyle(el)
    }
    const drawn = {
      bg: rgba(part('bg').backgroundColor),
      panel: rgba(part('panel').backgroundColor),
      raised: rgba(part('raised').backgroundColor),
      line: rgba(part('raised').borderTopColor),
      ink: rgba(part('ink').backgroundColor),
      mute: rgba(part('mute').backgroundColor),
      faint: rgba(part('faint').backgroundColor),
      accent: rgba(part('accent').backgroundColor),
    }
    const set = {
      bg: rgba(css.getPropertyValue('--bg').trim()),
      panel: rgba(css.getPropertyValue('--panel').trim()),
      raised: rgba(css.getPropertyValue('--raised').trim()),
      line: rgba(css.getPropertyValue('--line').trim()),
      ink: rgba(css.getPropertyValue('--ink').trim()),
      mute: rgba(css.getPropertyValue('--mute').trim()),
      faint: rgba(css.getPropertyValue('--faint').trim()),
      accent: rgba(css.getPropertyValue('--accent').trim()),
    }
    const panelLine = rgba(part('panel').borderRightColor)
    probe.remove()
    return { drawn, set, panelLine }
  })

const hex = (c: number[]) =>
  '#' +
  c
    .slice(0, 3)
    .map((x) => Math.round(x).toString(16).padStart(2, '0'))
    .join('')

const over = (top: number[], under: number[]) => top.slice(0, 3).map((x, i) => (x * top[3] + under[i] * (255 - top[3])) / 255)

test('every theme keeps its text, status colours and selected text readable on its plain surfaces', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/themes/index.html`)
    await page.getByRole('radio', { name: 'Proof' }).waitFor()
    const themes = (await page.getByRole('radio').allInnerTexts()).map((t) => t.trim())
    assert.ok(themes.includes('Corra'), `the picker doesn't list Corra: ${themes.join(', ')}`)
    for (const theme of themes) {
      await wear(page, theme)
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
          assert.ok(contrast(hex(read['--faint']), under) >= 3, `${where}: faint text is hard to read on ${surface}`)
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

const close = (a: number[], b: number[]) => [0, 1, 2].every((i) => Math.abs(a[i] - b[i]) <= 2)

test('every theme swatch draws the colours its stylesheet sets', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/themes/index.html`)
    await page.getByRole('radio', { name: 'Proof' }).waitFor()
    const themes = (await page.getByRole('radio').allInnerTexts()).map((t) => t.trim())
    for (const theme of themes) {
      await wear(page, theme)
      const id = await page.evaluate(() => document.documentElement.dataset.themeName!)
      const mode = page.getByRole('group', { name: 'Mode' })
      for (const pick of (await mode.count()) ? ['Light', 'Dark'] : [null]) {
        if (pick) await mode.getByRole('button', { name: pick }).click()
        const shown = await page.evaluate(() => document.documentElement.dataset.theme!)
        await page.waitForFunction(
          (want) => document.documentElement.dataset.themeName === want.id && document.documentElement.dataset.theme === want.mode,
          { id, mode: shown },
        )
        const { drawn, set, panelLine } = await swatchColours(page)
        const where = `${theme} ${shown}`
        for (const key of Object.keys(set) as (keyof typeof set)[]) {
          assert.ok(close(drawn[key], set[key]), `${where}: swatch ${key} differs from --${key}`)
        }
        assert.deepEqual(panelLine, set.line, `${where}: swatch panel border differs from --line`)
      }
    }
  } finally {
    await context.close()
  }
})

test('theme swatches are one radio group with roving focus and arrow keys', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/themes/index.html`)
    const radios = page.getByRole('radio')
    await page.getByRole('radio', { name: 'Proof' }).waitFor()
    const ids = await radios.evaluateAll((els) => els.map((el) => el.querySelector('[data-swatch]')?.getAttribute('data-swatch') ?? ''))
    assert.ok(ids.length > 1)
    const activeId = () => page.evaluate(() => document.activeElement?.querySelector('[data-swatch]')?.getAttribute('data-swatch') ?? null)
    const checkedId = () =>
      page.evaluate(() => document.querySelector('[role="radio"][aria-checked="true"] [data-swatch]')?.getAttribute('data-swatch') ?? null)
    assert.equal(await page.getByRole('radio', { name: 'Corra', exact: true }).getAttribute('tabindex'), '0')
    for (let i = 1; i < ids.length; i++) {
      const tab = await radios.nth(i).getAttribute('tabindex')
      assert.equal(tab, '-1')
    }
    await page.getByRole('radio', { name: 'Corra', exact: true }).focus()
    await page.keyboard.press('ArrowRight')
    assert.equal(await checkedId(), ids[1])
    assert.equal(await activeId(), ids[1])
    await page.keyboard.press('ArrowDown')
    assert.equal(await checkedId(), ids[2])
    assert.equal(await activeId(), ids[2])
    await page.keyboard.press('ArrowLeft')
    assert.equal(await checkedId(), ids[1])
    assert.equal(await activeId(), ids[1])
    await page.keyboard.press('ArrowUp')
    assert.equal(await checkedId(), ids[0])
    assert.equal(await activeId(), ids[0])
    await page.keyboard.press('ArrowLeft')
    assert.equal(await checkedId(), ids.at(-1))
    assert.equal(await activeId(), ids.at(-1))
    assert.equal(await page.getByRole('radio', { name: /Corra/ }).getAttribute('tabindex'), '-1')
  } finally {
    await context.close()
  }
})

test('a failed theme stylesheet load is retried the next time the theme is picked', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  let allow = false
  let blocked = 0
  await page.route('**/themes/harbor/*/theme.css*', async (route) => {
    if (!allow) {
      blocked++
      await route.abort()
      return
    }
    await route.continue()
  })
  try {
    await page.goto(`${base}tests/themes/index.html`)
    await page.getByRole('radio', { name: 'Harbor', exact: true }).waitFor()
    const warned = page.waitForEvent('console', (m) => m.text().includes("couldn't put on the harbor theme"))
    await page.getByRole('radio', { name: 'Harbor', exact: true }).click()
    await warned
    assert.ok(blocked > 0)
    allow = true
    await page.getByRole('radio', { name: 'Corra', exact: true }).click()
    const retried = page.waitForRequest((req) => /\/themes\/harbor\/.*theme\.css/.test(req.url()), { timeout: 2000 })
    await page.getByRole('radio', { name: 'Harbor', exact: true }).click()
    await retried
    await page.waitForFunction(() => getComputedStyle(document.body).backgroundColor === 'rgb(247, 249, 251)')
  } finally {
    await context.close()
  }
})
