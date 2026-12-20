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
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'limits'),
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

test('a kind with whole sizes offers only those sizes in the picker', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/limits/index.html`)
    assert.equal(await page.getByRole('button', { name: 'CPUs up to', exact: true }).count(), 0)
    assert.equal(await page.getByRole('button', { name: 'Memory up to', exact: true }).count(), 0)
    await page.getByRole('button', { name: 'Size', exact: true }).click()
    const labels = (await page.getByRole('menuitem').allTextContents()).map((s) => s.replace('✓', ''))
    assert.deepEqual(labels, [
      '2 CPUs, 4 GB',
      '2 CPUs, 8 GB',
      '4 CPUs, 8 GB',
      '4 CPUs, 16 GB',
      '4 CPUs, 32 GB',
      '8 CPUs, 32 GB',
      '8 CPUs, 64 GB',
    ])
    await page.getByRole('menuitem', { name: '8 CPUs, 32 GB', exact: true }).click()
    assert.deepEqual(await page.evaluate(() => window.pickedSizes), ['8x32'])
    await page.getByRole('button', { name: 'Size', exact: true }).waitFor()
  } finally {
    await context.close()
  }
})

test('the limit tip describes the chosen provider, not another one', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/limits/index.html`)
    await page.getByRole('button', { name: 'Limit:', exact: true }).click()
    const tip = await page.getByText(/while awake; while stopped/).textContent()
    assert.ok(tip?.includes('billed on them while awake'))
    assert.ok(!(await page.content()).includes('Starts small and grows on demand'))
  } finally {
    await context.close()
  }
})

test('a kind with disk sizes offers the disk for the chosen size and fits it', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/limits/index.html`)
    const disk = page.getByLabel('Disk in GB')
    assert.equal(await disk.inputValue(), '40')
    await disk.fill('80')
    await disk.blur()
    assert.deepEqual(await page.evaluate(() => window.pickedDisks), [80])
    await disk.fill('999')
    await disk.blur()
    assert.equal(await disk.inputValue(), '100')
    assert.deepEqual(await page.evaluate(() => window.pickedDisks), [80, 100])

    await page.getByRole('button', { name: 'Size', exact: true }).click()
    await page.getByRole('menuitem', { name: '2 CPUs, 4 GB', exact: true }).click()
    assert.equal(await disk.inputValue(), '60', 'a disk past the smaller size range fits to its maximum when shown')
    await disk.fill('61')
    await disk.blur()
    assert.equal(await disk.inputValue(), '60')
    assert.ok((await page.evaluate(() => window.pickedDisks)).every((n) => n <= 100))
  } finally {
    await context.close()
  }
})
