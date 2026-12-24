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
      openRename(): void
      openPalette(): void
      openPanel(): void
      toast(): void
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

const fill = (page: Page, selector: string) =>
  page
    .locator(selector)
    .first()
    .evaluate((el) => {
      const g = document.createElement('canvas').getContext('2d')!
      g.fillStyle = getComputedStyle(el).backgroundColor
      g.fillRect(0, 0, 1, 1)
      return [...g.getImageData(0, 0, 1, 1).data]
    })

const waitCss = (page: Page, selector: string, prop: string, expected: string, pseudo?: string) =>
  page.waitForFunction(
    (arg) => {
      const el = document.querySelector(arg.selector)
      return !!el && getComputedStyle(el, arg.pseudo ?? null).getPropertyValue(arg.prop) === arg.expected
    },
    { selector, prop, expected, pseudo },
  )

test('a proof theme sets every region value, a picture and glass', async () => {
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
    await page.waitForFunction(() => document.documentElement.dataset.themeName === 'proof')
    await page.evaluate(async () => {
      const fades = document.getAnimations().filter((a) => a instanceof CSSTransition)
      await Promise.all(fades.map((a) => a.finished))
    })
    assert.ok((await page.locator('[data-ui="button"]').count()) > 0)
    assert.ok((await page.locator('[data-ui="input"]').count()) > 0)

    assert.match(await css(page, '[data-ui="art"]', 'background-image'), /art\.svg/)
    assert.equal(await css(page, '[data-ui="art"]', 'background-position'), '30% 70%')
    assert.match(await css(page, '[data-ui="sidebar"]', 'background-color'), /0\.05098\d* 0\.10588\d* 0\.18039\d* \/ 0\.75\)/)
    assert.equal(await css(page, '[data-ui="sidebar"] section', 'border-top-color'), 'rgb(51, 81, 112)')
    assert.match(await css(page, '[data-ui="chat"]', 'background-color'), /0\.06274\d* 0\.12549\d* 0\.2 \/ 0\.8\)/)
    assert.deepEqual(await fill(page, '[data-ui="composer"]'), [22, 43, 69, 255])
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

    const art = page.locator('[data-ui="art"]')
    assert.equal(await art.evaluate((el) => getComputedStyle(el).animationDuration), '12s')

    await page.getByRole('button', { name: 'Proof menu' }).click()
    const menu = page.locator('[role="menu"][data-ui="menu"]')
    await menu.waitFor()
    assert.deepEqual(await fill(page, '[role="menu"][data-ui="menu"]'), [20, 41, 67, 255])
    await page.keyboard.press('Escape')
    await menu.waitFor({ state: 'detached' })

    await page.evaluate(() => window.proofFixture.openRename())
    const dialog = page.locator('[role="dialog"][data-ui="dialog"]')
    await dialog.waitFor()
    assert.deepEqual(await fill(page, '[role="dialog"][data-ui="dialog"]'), [26, 48, 77, 255])
    await page.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })

    await page.evaluate(() => window.proofFixture.openPalette())
    const palette = page.locator('[data-ui="command-palette"]')
    await palette.waitFor()
    assert.deepEqual(await fill(page, '[data-ui="command-palette"]'), [26, 48, 77, 255])
    await page.keyboard.press('Escape')
    await palette.waitFor({ state: 'detached' })

    await page.emulateMedia({ reducedMotion: 'reduce' })
    await page.waitForFunction(() => getComputedStyle(document.documentElement).getPropertyValue('--motion').trim() === '0')
    assert.equal(await art.evaluate((el) => getComputedStyle(el).animationDuration), '0s')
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

test('what opens over the page is solid, whatever a theme asks for', async () => {
  const parts = ['menu', 'dialog', 'command-palette', 'thread-card', 'composer', 'header'].map((part) => `[data-ui='${part}']`).join()
  shelved = [
    ...shelved,
    hostile(
      'glass',
      `:root { --bg: #102030; --raised: #ffffff14; --card-bg: #ffffff14; --menu-bg: linear-gradient(#fff, #000); --dialog-bg: transparent; --composer-bg: #0003 }
      ${parts} { background: linear-gradient(#0000, #0001), #fff2 }`,
    ),
  ]
  await inTheme('glass', async (page) => {
    const seeThrough: string[] = []
    const look = async (what: string, selector = what) => {
      await page.locator(selector).first().waitFor()
      const [, , , alpha] = await fill(page, selector)
      if (alpha < 255) seeThrough.push(what)
    }
    await look('the composer', '[data-ui="composer"]')
    await look('a request', '[data-request][data-safe]')
    await page.evaluate(() => window.proofFixture.toast())
    await look('a toast', '[aria-live="polite"] > div')
    await page.getByRole('button', { name: 'Changes, files and terminal' }).hover()
    await look('a tooltip', '[role="tooltip"]')
    await page.locator('[data-ui="thread-row"]').first().hover()
    await look('the thread card', '[data-ui="thread-card"]')
    await page.setViewportSize({ width: 390, height: 844 })
    await look('the bar', '[data-ui="header"]')
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.locator('[data-ui="thread-row"]').first().click({ button: 'right' })
    await look('a menu', '[data-ui="menu"]')
    await page.keyboard.press('Escape')
    await page.evaluate(() => window.proofFixture.openRename())
    await look('a dialog', '[data-ui="dialog"]')
    await page.keyboard.press('Escape')
    await page.evaluate(() => window.proofFixture.openPalette())
    await look('the command palette', '[data-ui="command-palette"]')
    assert.deepEqual(seeThrough, [])
  })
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

test('a scene hears where the cards are and where they scroll, and can only nudge them a little', async () => {
  shelved = [
    ...shelved,
    hostile(
      'nudge',
      "[data-ui='composer'] { translate: 0 calc(var(--scene-y) * 1px) }",
      `scene(({ move, height }) => ({ surfaces(list) {
        const c = list.find((s) => s.kind === 'composer')
        const [, top, , tall] = list.find((s) => s.kind === 'project-card')?.within ?? [0, 0, 0, 0]
        const text = list.find((s) => s.kind === 'content')?.box[3] ?? 0
        if (text > 100 && c?.box[2] > 100 && top > 0 && tall > 100 && top + tall < height) move(c.id, { y: 9999, opacity: 0, tilt: 'url(x)' })
        move(-1, { y: 5 })
      } }))`,
    ),
  ]
  await inTheme('nudge', async (page) => {
    await waitCss(page, '[data-ui="composer"]', 'translate', '0px 24px')
  })
})

test("a scene isn't told of a message in a turn that is scrolled away and not drawn", async () => {
  shelved = [
    ...shelved,
    hostile(
      'skipped',
      "[data-ui='composer'] { translate: 0 calc(var(--scene-y) * 1px) }",
      `scene(({ move }) => ({ surfaces(list) {
        const wide = (w) => list.some((s) => s.kind === 'user-message' && s.box[2] === w)
        if (wide(124)) move(list.find((s) => s.kind === 'composer').id, { y: wide(123) ? 9 : 3 })
      } }))`,
    ),
  ]
  await inTheme('skipped', async (page) => {
    await page.locator('[data-ui="composer"]').waitFor()
    await page.evaluate(() => {
      const turn = document.createElement('div')
      turn.style.cssText = 'position: fixed; top: -6000px; content-visibility: auto; contain-intrinsic-size: auto 220px'
      turn.innerHTML = '<div data-ui="user-message" style="margin-top: 6100px; width: 123px; height: 50px"></div>'
      const drawn = document.createElement('div')
      drawn.dataset.ui = 'user-message'
      drawn.style.cssText = 'position: fixed; top: 100px; width: 124px; height: 50px'
      document.body.append(turn)
      requestAnimationFrame(() => requestAnimationFrame(() => document.body.append(drawn)))
    })
    await waitCss(page, '[data-ui="composer"]', 'translate', '0px 3px')
  })
})

test('a scene hears that the message box grew without waiting for its next look', async () => {
  shelved = [
    ...shelved,
    hostile(
      'grown',
      "[data-ui='composer'] { translate: 0 calc(var(--scene-y) * 1px) }",
      `scene(({ move }) => ({ surfaces(list) {
        const c = list.find((s) => s.kind === 'composer')
        if (c) move(c.id, { y: c.box[3] > 200 ? 9 : 3 })
      } }))`,
    ),
  ]
  await inTheme(
    'grown',
    async (page) => {
      await waitCss(page, '[data-ui="composer"]', 'translate', '0px 3px')
      await page.clock.pauseAt(new Date(Date.now() + 60_000))
      await page.locator('[data-ui="composer"] textarea').fill('line\n'.repeat(9))
      await waitCss(page, '[data-ui="composer"]', 'translate', '0px 9px')
    },
    (page) => page.clock.install(),
  )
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

test('a scene whose drawing the browser drops is drawn again', async () => {
  shelved = [
    ...shelved,
    hostile(
      'dropped',
      "[data-ui='composer'] { translate: 0 calc(var(--scene-y) * 1px) }",
      `scene(({ canvas, move }) => {
        const gl = canvas.getContext('webgl2')
        const id = new Promise((done) => (self.found = done))
        let frames = 0
        return {
          surfaces: (list) => self.found(list.find((s) => s.kind === 'composer')?.id),
          frame() {
            if (++frames === 3) id.then((i) => { move(i, { y: Math.random() * 20 + 1 }); gl.getExtension('WEBGL_lose_context').loseContext() })
          },
        }
      })`,
    ),
  ]
  await inTheme('dropped', async (page) => {
    const nudge = () => page.locator('[data-ui="composer"]').evaluate((el) => el.style.getPropertyValue('--scene-y'))
    const first = await (
      await page.waitForFunction(() => document.querySelector<HTMLElement>('[data-ui="composer"]')?.style.getPropertyValue('--scene-y'))
    ).jsonValue()
    await page.waitForFunction(
      (was) => document.querySelector<HTMLElement>('[data-ui="composer"]')!.style.getPropertyValue('--scene-y') !== was,
      first,
    )
    assert.notEqual(await nudge(), first)
  })
})

test('Corra and the test themes keep text readable on the pixels behind it', async () => {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' })
  const looks = ['corra light', 'corra dark', 'harbor light', 'harbor dark', 'proof dark']
  try {
    const found = await Promise.all(
      looks.map(async (look) => {
        const [theme, mode] = look.split(' ')
        const page = await context.newPage()
        await page.goto(`${base}tests/themes/proof.html?theme=${theme}&mode=${mode}`)
        await page.locator('.shiki').first().waitFor()
        await page.evaluate(() => document.fonts.ready.then(() => {}))
        await answerable(page)
        const seen = await textOnScreen(page)
        assert.ok(seen.length >= 5, `${look}: only ${seen.length} texts found`)
        return (await unreadable(page, seen)).map((p) => `${look}: ${p}`)
      }),
    )
    assert.deepEqual(found.flat(), [])
  } finally {
    await context.close()
  }
})
