import fs from 'node:fs'
import path from 'node:path'
import { chromium, type Page } from 'playwright'
import { createServer } from 'vite'
import { pack, place, shelf, type Packed, type Swatch } from './pack.ts'
import { answersReady, scrollThread, showHoverControls, textOnScreen, unreadable } from './readable.ts'

const web = path.resolve(import.meta.dirname, '..')

const [dir, out, ...rest] = process.argv.slice(2)
if (!dir || !out || rest.length) {
  console.error(`usage: scripts/theme DIR OUT
  Checks the theme in DIR on real pages, then packs it into the shelf OUT:
  OUT/list.json, and the theme's files in OUT/ID/VERSION/. DIR's name is the theme's id.`)
  process.exit(2)
}

const WIDE = { name: 'wide window', width: 1920, height: 1080, scale: 1, pane: '' }
const VIEWS = [
  { name: 'window', width: 1326, height: 644, scale: 1.44, pane: '' },
  { name: 'window with the panel', width: 1326, height: 644, scale: 1.44, pane: 'panel' },
  { name: 'phone thread', width: 390, height: 844, scale: 1, pane: 'thread' },
  { name: 'phone sidebar', width: 390, height: 844, scale: 1, pane: 'sidebar' },
]
const SCROLLED = [1, 0.75, 0.5, 0.25, 0]
const TOKENS = ['bg', 'panel', 'raised', 'line', 'ink', 'mute', 'faint', 'accent']

let packed: Packed = pack(dir)
const { id, modes, scene } = packed.entry
const server = await createServer({
  root: web,
  configFile: path.join(web, 'vite.config.ts'),
  cacheDir: path.join(web, 'node_modules', '.vite-tests', 'theme-pack'),
  logLevel: 'error',
  plugins: [shelf(() => [packed])],
  server: { port: 0, strictPort: false, hmr: false },
})
await server.listen()
const base = server.resolvedUrls!.local[0]
const browser = await chromium.launch({
  args: ['--enable-unsafe-swiftshader'],
})
const problems: string[] = []

async function open(mode: string, view: (typeof VIEWS)[0], still: boolean) {
  const context = await browser.newContext({
    viewport: { width: view.width, height: view.height },
    deviceScaleFactor: view.scale,
    reducedMotion: still ? 'reduce' : 'no-preference',
  })
  const page = await context.newPage()
  page.on('console', (m) => {
    if (m.type() === 'warning' && m.text().includes('theme')) problems.push(m.text())
  })
  await page.goto(`${base}tests/themes/proof.html?theme=${id}&mode=${mode}&pane=${view.pane}`)
  await page.waitForFunction((id) => document.documentElement.dataset.themeName === id, id, { timeout: 15_000 })
  await page
    .locator(view.pane === 'sidebar' ? '[data-ui="thread-row"]' : '.shiki')
    .first()
    .waitFor()
  const hidden = await page.evaluate(async (lib) => {
    const { hiddenByTheme } = await import(lib)
    return [...document.querySelectorAll('[data-request][data-safe]')].some((el) => hiddenByTheme(el))
  }, '/src/lib/theme.ts')
  if (hidden) problems.push(`${mode} ${view.name}: it covers or hides a request`)
  await page.waitForLoadState('networkidle')
  await showHoverControls(page)
  await page.waitForTimeout(scene ? 1500 : 300)
  return page
}

async function readable(page: Page, where: string, scrolled: number[]) {
  for (const part of scrolled) {
    await scrollThread(page, part, scene ? 600 : 120)
    await answersReady(page)
    const bad = await unreadable(page, await textOnScreen(page))
    problems.push(...bad.map((p) => `${where}: ${p}`))
  }
}

const swatches: Partial<Record<string, Swatch>> = {}
const previews = new Map<string, Buffer>()

async function look(mode: string) {
  const page = await open(mode, WIDE, true)
  swatches[mode] = await page.evaluate((names) => {
    const css = getComputedStyle(document.documentElement)
    return Object.fromEntries(names.map((n) => [n, css.getPropertyValue(`--${n}`).trim()]))
  }, TOKENS)
  await readable(page, `${mode} ${WIDE.name}`, SCROLLED)
  await page.addStyleTag({
    content:
      '[data-ui=art] ~ *:not([data-ui=scene]) { visibility: hidden !important } [data-ui=art] ~ * * { visibility: hidden !important } [data-ui=chat]::before, [data-ui=chat]::after { visibility: visible !important }',
  })
  await page.setViewportSize({ width: 1280, height: 640 })
  await page.waitForTimeout(scene ? 1200 : 200)
  const shot = (await page.screenshot()).toString('base64')
  const small = await page.evaluate(async (shot) => {
    const img = new Image()
    img.src = `data:image/png;base64,${shot}`
    await img.decode()
    const c = document.createElement('canvas')
    c.width = 320
    c.height = 160
    const g = c.getContext('2d')!
    g.imageSmoothingQuality = 'high'
    g.drawImage(img, 0, 0, 320, 160)
    return c.toDataURL('image/webp', 0.72).split(',')[1]
  }, shot)
  previews.set(`preview-${mode}.webp`, Buffer.from(small, 'base64'))
  swatches[mode].art = `preview-${mode}.webp`
  await page.context().close()
}

const checks = [
  ...modes.map((mode) => () => look(mode)),
  ...modes.flatMap((mode) =>
    VIEWS.map((view) => async () => {
      const page = await open(mode, view, true)
      await readable(page, `${mode} ${view.name}`, view.pane === 'sidebar' ? [1] : SCROLLED)
      await page.context().close()
    }),
  ),
  ...modes
    .filter(() => scene)
    .map((mode) => async () => {
      const page = await open(mode, VIEWS[0], false)
      for (const at of ['', ' later']) {
        await readable(page, `${mode} moving${at}`, [1, 0.5])
        await page.waitForTimeout(1500)
      }
      await page.context().close()
    }),
]
const AT_ONCE = scene ? 1 : 3
await Promise.all(
  Array.from({ length: AT_ONCE }, async () => {
    for (let check = checks.shift(); check; check = checks.shift()) await check()
  }),
)
await browser.close()
await server.close()

if (problems.length) {
  console.error(`${id} isn't packed:\n${[...new Set(problems)].join('\n')}`)
  process.exit(1)
}
packed = pack(dir, { files: previews, swatches: Object.fromEntries(modes.map((m) => [m, swatches[m]!])) })
fs.mkdirSync(out, { recursive: true })
place(out, packed)
const size = [...packed.bytes.values()].reduce((n, b) => n + b.length, 0)
console.log(`${id} ${packed.entry.version}: ${packed.bytes.size} files, ${Math.round(size / 1024)} KB`)
process.exit(0)
