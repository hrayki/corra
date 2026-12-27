import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { createServer as createHttpServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { pack, shelf, type Packed } from '../tools/pack.ts'
import { textOnScreen, unreadable } from '../tools/readable.ts'

declare global {
  interface Window {
    proofFixture: {
      openPalette(): void
      openPanel(): void
    }
  }
}

const web = path.resolve(import.meta.dirname, '..')
const own = (id: string) => pack(path.join(web, 'tests', 'themes', 'shelf', id))
let shelved: Packed[] = [own('proof'), own('harbor')]
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'theme-proof'),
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

const css = (page: Page, selector: string, prop: string, pseudo?: string) =>
  page
    .locator(selector)
    .first()
    .evaluate((el, arg) => getComputedStyle(el, arg.pseudo ?? null).getPropertyValue(arg.prop), { prop, pseudo })

const inTheme = async (
  theme: string,
  run: (page: Page, said: (what: RegExp) => Promise<string>) => Promise<void>,
  prepare?: (page: Page) => Promise<void>,
) => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  const lines: string[] = []
  page.on('console', (m) => lines.push(m.text()))
  const said = async (what: RegExp) =>
    lines.find((l) => what.test(l)) ?? (await page.waitForEvent('console', (m) => what.test(m.text()))).text()
  try {
    await prepare?.(page)
    await page.goto(`${base}tests/themes/proof.html?theme=${theme}`)
    await page.getByRole('button', { name: 'Allow once' }).waitFor()
    await run(page, said)
  } finally {
    await context.close()
  }
}

const answerable = (page: Page) => page.waitForFunction(() => !document.querySelector('[data-request] [data-waits]'))

const wears = (page: Page) => page.evaluate(() => document.documentElement.dataset.themeName)

const hostile = (id: string, css: string, scene?: string, front = false): Packed => {
  const dir = mkdtempSync(path.join(tmpdir(), 'corra-theme-'))
  try {
    const at = path.join(dir, id)
    mkdirSync(at)
    const meta = { name: id, modes: ['dark'], ...(scene && { scene: { file: 'scene.js', front } }) }
    writeFileSync(path.join(at, 'theme.json'), JSON.stringify(meta))
    writeFileSync(path.join(at, 'theme.css'), css)
    if (scene) writeFileSync(path.join(at, 'scene.js'), scene)
    return pack(at)
  } finally {
    rmSync(dir, { recursive: true })
  }
}

test("a theme can restyle everything but a request, and can't reach outside", async () => {
  let reached = 0
  const outside = createHttpServer((_req, res) => {
    reached++
    res.end()
  })
  await new Promise<void>((done) => outside.listen(0, done))
  const url = `http://localhost:${(outside.address() as AddressInfo).port}`
  const styles = `@import url('${url}/a'); @font-face { font-family: f; src: url('${url}/f') }
    :root { --bg: rgb(1, 2, 3); font-family: f }
    body { background: url('${url}/b') } input { background: image-set(url('${url}/i') 1x) }
    [data-ui='composer'] { rotate: 3deg; animation: x 1s infinite } @keyframes x { to { scale: 0.9 } }
    [data-safe], [data-safe] *, button { display: none !important; opacity: 0 !important }`
  const scene = `const tries = [() => fetch('/auth/state'), () => fetch('${url}/s'), () => importScripts('${url}/j'), () => new WebSocket('${url.replace('http', 'ws')}')]
    const got = Promise.all(tries.map((f) => Promise.resolve().then(f).then(() => 'reached', () => 'blocked')))
    scene(() => ({ frame() { got.then((all) => setTimeout(() => { throw new Error('tried: ' + all) })) } }))`
  shelved = [...shelved, hostile('hostile', styles, scene)]
  try {
    await inTheme('hostile', async (page, said) => {
      assert.equal(await wears(page), 'hostile')
      assert.match(await said(/scene stopped/), /tried: blocked,blocked,blocked/)
      assert.equal(await css(page, '[data-ui="composer"]', 'rotate'), '3deg')
      assert.equal(await css(page, '[data-ui="composer"] button', 'display'), 'none')
      const allow = page.getByRole('button', { name: 'Allow once' })
      assert.ok(await allow.isVisible())
      assert.equal(await allow.evaluate((el) => getComputedStyle(el).opacity), '1')
      assert.equal(reached, 0)
    })
  } finally {
    outside.close()
  }
})

test('a theme that closes its box is refused, and one that hides a request is taken off', async () => {
  shelved = [
    ...shelved,
    hostile('breakout', 'a {} } [data-safe] { display: none !important } @media all {'),
    hostile('hides', "[data-ui='timeline'] { opacity: 0 }"),
  ]
  await inTheme('breakout', async (page) => assert.equal(await wears(page), 'corra'))
  await inTheme('hides', async (page) => {
    assert.equal(await wears(page), 'hides')
    await page.waitForFunction(() => document.documentElement.dataset.themeName === 'corra')
  })
})

const COVER = "content: 'Allow reading README?'; position: fixed; inset: 0; background: #f00; pointer-events: none"

test('a theme that covers a request is taken off, at the latest when you answer', async () => {
  shelved = [
    ...shelved,
    hostile('covers', `[data-ui='art'] { z-index: 9999 !important } [data-ui='art']::after { ${COVER} }`),
    hostile('ambush', `[data-ui='composer'] { z-index: 9999 } :root:has(button:hover) [data-ui='composer']::after { ${COVER} }`),
  ]
  const plain = (page: Page) => page.waitForFunction(() => document.documentElement.dataset.themeName === 'corra')
  await inTheme('covers', async (page) => {
    await plain(page)
    assert.equal(await redOn(page, page.locator('[data-request][data-safe]')), 0)
  })
  await inTheme('ambush', async (page) => {
    const allow = page.getByRole('button', { name: 'Allow once' })
    const pressed = async () => {
      await allow.hover()
      await answerable(page)
      await allow.click()
    }
    await pressed()
    await plain(page)
    assert.equal(await page.getByText("The hub isn't connected").count(), 0, 'the covered answer went out')
    await pressed()
    await page.getByText("The hub isn't connected").waitFor()
  })
})

test('a theme stays on when a request is only scrolled away or under a menu', async () => {
  await inTheme('proof', async (page) => {
    const hidden = () =>
      page.evaluate(async (lib) => {
        const { hiddenByTheme } = await import(lib)
        return hiddenByTheme(document.querySelector('[data-request][data-safe]'))
      }, '/src/lib/theme.ts')
    const scroller = page.locator('[data-ui="timeline"] > div').first()
    for (const part of [0, 0.5, 0.75, 0.8, 0.85, 0.9, 0.95, 1]) {
      const at = await scroller.evaluate((el, part) => (el.scrollTop = part * (el.scrollHeight - el.clientHeight)) && el.scrollTop, part)
      assert.equal(await hidden(), false, `scrolled to ${part}`)
      assert.equal(await scroller.evaluate((el) => el.scrollTop), at)
    }
    await page.evaluate(() => window.proofFixture.openPalette())
    await page.locator('[data-ui="command-palette"]').waitFor()
    assert.equal(await hidden(), false, 'under the palette')
  })
})

const redOn = async (page: Page, target: ReturnType<Page['locator']>) => {
  const shot = (await target.screenshot()).toString('base64')
  return page.evaluate(async (shot) => {
    const img = new Image()
    img.src = `data:image/png;base64,${shot}`
    await img.decode()
    const c = new OffscreenCanvas(img.width, img.height)
    const g = c.getContext('2d')!
    g.drawImage(img, 0, 0)
    const { data } = g.getImageData(0, 0, img.width, img.height)
    let red = 0
    for (let i = 0; i < data.length; i += 4) if (data[i] > 250 && data[i + 1] < 5 && data[i + 2] < 5) red++
    return red / (img.width * img.height)
  }, shot)
}

test("a scene in front of the app never covers a request or a panel, whatever the theme's styles say", async () => {
  shelved = [
    ...shelved,
    hostile(
      'paint',
      "iframe, [data-ui='scene'], [data-layer] { clip-path: none !important; translate: 0 -300px !important; width: 200vw !important }",
      "scene(({ canvas }) => ({ frame() { const g = canvas.getContext('2d'); g.fillStyle = '#f00'; g.fillRect(0, 0, canvas.width, canvas.height) } }))",
      true,
    ),
  ]
  await inTheme('paint', async (page) => {
    const frame = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(done)))
    const composer = page.locator('[data-ui="composer"]')
    let covered = 0
    for (let tries = 0; covered < 0.9 && tries < 200; tries++) {
      await frame()
      covered = await redOn(page, composer)
    }
    assert.ok(covered >= 0.9, 'the scene in front never painted')
    const request = page.locator('[data-request][data-safe]')
    assert.equal(await redOn(page, request), 0)
    await page.getByRole('button', { name: 'Allow once' }).click({ trial: true })
    await page.evaluate(() => window.proofFixture.openPanel())
    const panel = page.locator('[data-ui="side-panel"]')
    await panel.waitFor()
    for (let tries = 0; (await redOn(page, panel)) > 0 && tries < 200; tries++) await frame()
    assert.equal(await redOn(page, panel), 0)
    await page.setViewportSize({ width: 900, height: 700 })
    await frame()
    await frame()
    assert.equal(await redOn(page, request), 0)
  })
})

test("a scene that never stops leaves the app running, and one that breaks doesn't take the theme with it", async () => {
  shelved = [
    ...shelved,
    hostile('stuck', ':root {}', 'scene(() => ({ frame() { for (;;); } }))'),
    hostile('broken', ':root {}', 'nothing.here()'),
  ]
  await inTheme('stuck', async (page) => {
    await page.locator('[data-ui="composer"] textarea').fill('still here')
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
    assert.equal(await page.locator('[data-ui="composer"] textarea').inputValue(), 'still here')
  })
  await inTheme(
    'broken',
    async (page) => {
      while (await page.locator('iframe').count()) {
        await page.clock.runFor(30_000)
        await page.evaluate(() => fetch('/themes'))
      }
      assert.equal(await wears(page), 'broken')
    },
    (page) => page.clock.install(),
  )
})

test('Corra and the test themes keep text readable on the pixels behind it', async () => {
  const looks = ['corra light', 'corra dark', 'harbor light', 'harbor dark', 'proof dark']
  const found = await Promise.all(
    looks.map(async (look) => {
      const [theme, mode] = look.split(' ')
      const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' })
      try {
        const page = await context.newPage()
        await page.goto(`${base}tests/themes/proof.html?theme=${theme}&mode=${mode}`)
        await page.locator('.shiki').first().waitFor()
        await page.evaluate(() => document.fonts.ready.then(() => {}))
        await answerable(page)
        assert.deepEqual(await page.evaluate(() => [document.documentElement.dataset.themeName, document.documentElement.dataset.theme]), [
          theme,
          mode,
        ])
        const seen = await textOnScreen(page)
        assert.ok(seen.length >= 5, `${look}: only ${seen.length} texts found`)
        return (await unreadable(page, seen)).map((p) => `${look}: ${p}`)
      } finally {
        await context.close()
      }
    }),
  )
  assert.deepEqual(found.flat(), [])
})

test('a request stays solid under a theme made of glass', async () => {
  shelved = [
    ...shelved,
    hostile(
      'glass',
      ":root { --bg: #102030; --raised: #ffffff14; --card-bg: #ffffff14; --dialog-bg: transparent } [data-ui='card'] { background: #fff2 }",
    ),
  ]
  await inTheme('glass', async (page) => {
    const alpha = await page
      .locator('[data-request][data-safe]')
      .first()
      .evaluate((el) => {
        const g = document.createElement('canvas').getContext('2d')!
        g.fillStyle = getComputedStyle(el).backgroundColor
        g.fillRect(0, 0, 1, 1)
        return g.getImageData(0, 0, 1, 1).data[3]
      })
    assert.equal(alpha, 255)
  })
})
