import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'
import { decodeBytes } from '../src/lib/skills.ts'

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

const savedCall = async (page: import('playwright').Page, name: string) => {
  await page.waitForFunction((skill) => window.calls.some((c) => c.op === 'set_skill' && c.name === skill), name)
  const call = await page.evaluate((skill) => window.calls.filter((c) => c.op === 'set_skill' && c.name === skill).at(-1), name)
  assert.ok(call)
  return call
}

test('a skill shows its description and files, with binary files marked uneditable', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByText('Review changes carefully').waitFor()
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'SKILL.md', exact: true }).waitFor()
    await page.getByRole('link', { name: 'notes.md', exact: true }).waitFor()
    await page.getByRole('link', { name: 'data.bin', exact: true }).click()
    await page.getByText(/binary file/).waitFor()
    assert.equal(await page.getByRole('textbox').count(), 0)
  } finally {
    await context.close()
  }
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
    const next = '---\nname: review\ndescription: Review changes carefully\n---\nCheck every line.\n'
    await editor.fill(next)
    await editor.locator('..').getByRole('button', { name: 'Save' }).click()
    const call = await savedCall(page, 'review')
    const files = call.files ?? []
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

test('a new skill can be added with its starting SKILL.md', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByRole('button', { name: 'Add a skill' }).click()
    await page.getByRole('menuitem', { name: 'Write one here' }).click()
    await page.getByLabel('Skill name').fill('deploy')
    const body = '---\nname: deploy\ndescription: Ship a release\n---\nPush the tag.\n'
    await page.getByRole('textbox', { name: 'SKILL.md' }).fill(body)
    await page.getByRole('button', { name: 'Add', exact: true }).click()
    const call = await savedCall(page, 'deploy')
    assert.deepEqual(
      (call.files ?? []).map((f) => f.path),
      ['SKILL.md'],
    )
    assert.equal(new TextDecoder().decode(decodeBytes(call.files![0].data)), body)
    await page.getByText('Ship a release').waitFor()
    await page.getByText('deploy', { exact: true }).waitFor()
  } finally {
    await context.close()
  }
})

test('a file inside a skill can be deleted', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/skillsettings/index.html#/settings/agents`)
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await page.getByRole('link', { name: 'notes.md', exact: true }).click()
    await page.getByRole('button', { name: 'Remove file' }).click()
    await page.getByText('Removes notes.md from this skill.').waitFor()
    await page.getByRole('button', { name: 'Remove file' }).click()
    const call = await savedCall(page, 'review')
    const paths = (call.files ?? []).map((f) => f.path)
    assert.ok(!paths.includes('notes.md'))
    assert.ok(paths.includes('SKILL.md'))
    await page.getByRole('link', { name: 'SKILL.md', exact: true }).waitFor()
    assert.equal(await page.getByText('notes.md', { exact: true }).count(), 0)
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
