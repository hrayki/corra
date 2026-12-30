import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'
import { decodeBytes } from '../src/lib/skills.ts'
import { refusing, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeHub = path.join(web, 'tests', 'skillsettings', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'skillsettings'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? fakeHub : null),
      },
    ],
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

test('a skill file can be edited and saved', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'SKILL.md', exact: true }).click()
    const editor = page.getByRole('textbox', { name: 'SKILL.md' })
    await editor.waitFor()
    assert.deepEqual(await sent(page, 'get_skill'), { op: 'get_skill', name: 'review' })
    const next = '---\nname: review\ndescription: Review changes carefully\n---\nCheck every line.\n'
    await editor.fill(next)
    await editor.locator('..').getByRole('button', { name: 'Save' }).click()
    const { name, files } = await sent(page, 'set_skill')
    assert.equal(name, 'review')
    const saved = files.find((f) => f.path === 'SKILL.md')
    assert.ok(saved)
    assert.equal(new TextDecoder().decode(decodeBytes(saved.data)), next)
    assert.ok(files.some((f) => f.path === 'data.bin'))
    assert.ok(files.some((f) => f.path === 'notes.md'))
    await editor.locator('..').getByRole('button', { name: 'Save' }).waitFor({ state: 'hidden' })
  } finally {
    await context.close()
  }
})

test('unsaved skill file text stays with its own file across file switches', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'SKILL.md', exact: true }).click()
    const skill = page.getByRole('textbox', { name: 'SKILL.md' })
    await skill.waitFor()
    await skill.fill('draft for SKILL.md')
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'notes.md', exact: true }).click()
    const notes = page.getByRole('textbox', { name: 'notes.md' })
    await notes.waitFor()
    assert.equal(await notes.inputValue(), 'Keep notes short.\n')
    await notes.fill('draft for notes.md')
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'SKILL.md', exact: true }).click()
    await skill.waitFor()
    assert.equal(await skill.inputValue(), 'draft for SKILL.md')
    await skill.locator('..').getByRole('button', { name: 'Save' }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('a skill is removed after a yes, and stays when the hub says no', async () => {
  const page = await browser.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByRole('link', { name: 'review', exact: true }).click()
    const remove = page.getByRole('button', { name: 'Remove skill' })
    await remove.click()
    assert.ok(await unsent(page, 'delete_skill'))
    await refusing(page, 'delete_skill', async (why) => {
      await remove.click()
      await page.getByText(why).waitFor()
    })
    await remove.click()
    assert.deepEqual(await sent(page, 'delete_skill'), { op: 'delete_skill', name: 'review' })
    await page.getByRole('heading', { name: 'Agents', level: 1 }).waitFor()
    assert.equal(await page.getByRole('link', { name: 'review', exact: true }).count(), 0)
  } finally {
    await page.close()
  }
})
