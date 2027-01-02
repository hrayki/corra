import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { answers, refusing, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const hub = path.join(web, 'tests', 'mcp', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string
let outside: http.Server
let signIn: string

before(async () => {
  outside = http.createServer((_, res) => res.end('sign in here'))
  await new Promise<void>((done) => outside.listen(0, '127.0.0.1', done))
  signIn = `http://127.0.0.1:${(outside.address() as AddressInfo).port}/authorize`
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'mcp'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'heard-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? hub : null),
      },
    ],
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
  outside?.close()
})

async function at(route: string, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext({ viewport: { width: 1200, height: 900 }, timezoneId: 'Europe/Copenhagen' })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/mcp/index.html${route}`)
    await run(page)
  } finally {
    await context.close()
  }
}

const press = (within: Page | ReturnType<Page['locator']>, name: string | RegExp) =>
  within.getByRole('button', { name, exact: true }).click()

const row = (page: Page, id: string) => page.locator(`[data-server="${id}"]`)

test('a server is added with its token, and a refused one stays typed', () =>
  at('#/settings/accounts', async (page) => {
    assert.deepEqual(await sent(page, 'list_mcp'), { op: 'list_mcp' })
    await press(page, 'Add a server')
    await page.getByLabel('Address').fill('depths.test/mcp')
    await refusing(page, 'look_mcp', async (why) => {
      await press(page, 'Connect')
      await page.getByText(why).waitFor()
    })
    await press(page, 'Connect')
    assert.deepEqual(await sent(page, 'look_mcp'), { op: 'look_mcp', url: 'depths.test/mcp' })
    const token = page.getByLabel('Token')
    await token.fill('t0ken')
    await refusing(page, 'add_mcp', async (why) => {
      await press(page, 'Add')
      await page.getByText(why).waitFor()
      assert.equal(await token.inputValue(), 't0ken')
    })
    await press(page, 'Use another header')
    await page.getByLabel('Header', { exact: true }).fill('X-Api-Key')
    await press(page, 'Add')
    assert.deepEqual(await sent(page, 'add_mcp'), {
      op: 'add_mcp',
      url: 'depths.test/mcp',
      name: 'depths',
      key: { kind: 'header', name: 'X-Api-Key', value: 't0ken' },
    })
  }))

test('a server that needs your own app is added with it, and its sign-in opens in the same click', () =>
  at('#/settings/accounts', async (page) => {
    await answers(page, 'look_mcp', { needs: 'client', can_sign_in: true, name: 'depths', back: 'https://corra.test/mcp/signed-in' })
    await press(page, 'Add a server')
    await page.getByLabel('Address').fill('depths.test/mcp')
    await press(page, 'Connect')
    await page.getByText('https://corra.test/mcp/signed-in').waitFor()
    await page.getByLabel('Client ID').fill('app-1')
    await page.evaluate((url) => void (window.replies.page = url), signIn)
    const opened = page.context().waitForEvent('page')
    await page.getByLabel('Client ID').press('Enter')
    const { key } = await sent(page, 'add_mcp')
    assert.deepEqual(key, { kind: 'browser', client: { id: 'app-1' } })
    assert.deepEqual(await sent(page, 'sign_in_mcp'), { op: 'sign_in_mcp', server: 's9' })
    const tab = await opened
    await tab.waitForURL(signIn)
    assert.equal(await tab.evaluate(() => window.opener), null)
  }))

test('a server is changed, switched off in parts, given, signed out and removed', () =>
  at('#/settings/accounts', async (page) => {
    const one = row(page, 's1')
    await press(one, 'tideboard')
    const name = one.getByLabel('Server name')
    await name.fill('Tides')
    await name.press('Enter')
    assert.deepEqual(await sent(page, 'change_mcp'), { op: 'change_mcp', server: 's1', name: 'Tides' })

    await press(one, 'Tools')
    await one.getByRole('switch', { name: 'delete_note' }).click()
    assert.deepEqual(await sent(page, 'switch_mcp_tool'), { op: 'switch_mcp_tool', server: 's1', tool: 'delete_note', on: false })

    await press(one, 'Give it to')
    await page.getByRole('menuitem', { name: 'Lead' }).click()
    assert.deepEqual(await sent(page, 'give_mcp'), { op: 'give_mcp', server: 's1', to: { thread: 'c1' }, given: true })
    await press(one, 'Take it from website')
    assert.deepEqual(await sent(page, 'give_mcp'), { op: 'give_mcp', server: 's1', to: { project: 'p1' }, given: false })

    await press(one, 'Sign out')
    assert.ok(await unsent(page, 'sign_out_mcp'))
    await press(one, 'Sign out')
    assert.deepEqual(await sent(page, 'sign_out_mcp'), { op: 'sign_out_mcp', server: 's1' })

    await press(one, 'Remove')
    assert.ok(await unsent(page, 'remove_mcp'))
    await refusing(page, 'remove_mcp', async (why) => {
      await press(one, 'Remove')
      await one.getByText(why).waitFor()
    })
    await press(one, 'Remove')
    await press(one, 'Remove')
    assert.deepEqual(await sent(page, 'remove_mcp'), { op: 'remove_mcp', server: 's1' })
  }))

test('a server that needs something gets it from its own row', () =>
  at('#/settings/accounts', async (page) => {
    const token = row(page, 's3')
    await press(token, 'Replace token')
    await token.getByLabel('Token').fill('new')
    await press(token, 'Save')
    assert.deepEqual(await sent(page, 'change_mcp'), { op: 'change_mcp', server: 's3', key: { kind: 'token', token: 'new' } })

    const away = row(page, 's4')
    await press(away, 'lanternfish')
    await away.getByText('HTTP 502').waitFor()
    await press(away, 'Try again')
    assert.deepEqual(await sent(page, 'try_mcp'), { op: 'try_mcp', server: 's4' })
  }))

test('a server that changes leaves the page where you scrolled it', () =>
  at('#/settings/accounts', async (page) => {
    const add = page.getByRole('button', { name: 'Add a server' })
    await add.evaluate((e) => e.scrollIntoView())
    const top = () => add.evaluate((e) => Math.round(e.getBoundingClientRect().top))
    const before = await top()
    await page.evaluate(() => window.signedIn())
    await row(page, 's2').getByText('ledger.test/mcp').waitFor()
    await row(page, 's3').getByText('quarry.test/mcp').waitFor()
    assert.equal(await top(), before)
  }))

test('a manager gets a server for itself alone', () =>
  at('#/manager/c1', async (page) => {
    await press(page, 'MCP servers')
    await press(page, 'Add an MCP server')
    await page.getByRole('menuitem', { name: 'tideboard' }).click()
    assert.deepEqual(await sent(page, 'give_mcp'), { op: 'give_mcp', server: 's1', to: { thread: 'c1' }, given: true })
  }))

test('where a sign-in ended, the thread has the way back in, and says when the browser tab is open', () =>
  at('#/', async (page) => {
    await page.evaluate((url) => void (window.replies.page = url), signIn)
    const opened = page.context().waitForEvent('page')
    await press(page, 'Sign in again')
    assert.deepEqual(await sent(page, 'sign_in_mcp'), { op: 'sign_in_mcp', server: 's2' })
    await (await opened).waitForURL(signIn)
    const again = page.getByRole('link', { name: 'Open again' })
    assert.equal(await again.getAttribute('href'), signIn)
    await press(page, 'Cancel')
    await page.getByRole('button', { name: 'Sign in again' }).waitFor()
  }))

test('a sign-in that failed or was declined leaves a fresh one to start, not the page that was used up', () =>
  at('#/', async (page) => {
    await page.evaluate((url) => void (window.replies.page = url), signIn)
    await press(page, 'Sign in again')
    await page.getByRole('link', { name: 'Open again' }).waitFor()
    await sent(page, 'sign_in_mcp')
    await page.evaluate(() => window.nowIs('s2', { signing_in: false, sign_in_failed: 'you said no there' }))
    await page.getByText('you said no there').waitFor()
    await press(page, 'Sign in again')
    assert.deepEqual(await sent(page, 'sign_in_mcp'), { op: 'sign_in_mcp', server: 's2' })
  }))

test('a server that asks for a sign-in can be given a token instead, also when it can’t be looked at', () =>
  at('#/settings/accounts', async (page) => {
    const one = row(page, 's5')
    await press(one, 'parcel')
    await refusing(page, 'look_mcp', async (why) => {
      await press(one.getByText('Not signed in yet').locator('xpath=../..'), 'Change')
      await one.getByText(why).waitFor()
      await one.getByLabel('Token').waitFor()
    })
    await press(one, 'Cancel')
    await answers(page, 'look_mcp', { needs: 'sign_in', can_sign_in: true, name: 'parcel', back: 'https://corra.test/mcp/signed-in' })
    await press(one.getByText('Not signed in yet').locator('xpath=../..'), 'Change')
    assert.deepEqual(await sent(page, 'look_mcp'), { op: 'look_mcp', server: 's5' })
    await press(one, 'Use a token')
    await one.getByLabel('Token').fill('t0ken')
    await press(one, 'Save')
    assert.deepEqual(await sent(page, 'change_mcp'), { op: 'change_mcp', server: 's5', key: { kind: 'token', token: 't0ken' } })
  }))

test('a server that could do more is fine, and an address with hidden values never goes back', () =>
  at('#/settings/accounts', async (page) => {
    const one = row(page, 's6')
    await press(one, 'Sign in for more')
    assert.deepEqual(await sent(page, 'sign_in_mcp'), { op: 'sign_in_mcp', server: 's6' })
    await press(one, 'soundings')
    await press(one.getByText('soundings.test/mcp?key=[hidden]').locator('xpath=../../..'), 'Change')
    const address = one.getByLabel('Address')
    assert.equal(await address.inputValue(), '')
    assert.ok(await one.getByRole('button', { name: 'Save' }).isDisabled())
    await address.fill('https://soundings.test/mcp?key=new')
    await press(one, 'Save')
    assert.deepEqual(await sent(page, 'change_mcp'), { op: 'change_mcp', server: 's6', url: 'https://soundings.test/mcp?key=new' })
  }))

test('a server’s form goes back with every answer in its place, and waits for what it must have', () =>
  at('#/', async (page) => {
    const card = page.locator('[data-request="hub-1"]')
    await card.getByLabel('People').fill('20')
    await press(card, 'Answer')
    assert.ok(await unsent(page, 'respond'))
    await card.getByLabel('People').fill('4')
    await press(card, 'Answer')
    await card.getByRole('alert').waitFor()
    assert.ok(await unsent(page, 'respond'))
    await press(card, 'Archive')
    await press(card, 'Camera')
    await card.getByLabel('When').fill('2027-01-04T09:40')
    await press(card, 'Answer')
    const { response } = await sent(page, 'respond')
    assert.deepEqual(response, {
      type: 'answers',
      answers: [['Survey'], ['Archive'], ['4'], ['Drone', 'Camera'], ['2027-01-04T08:40:00.000Z'], ['No']],
    })
  }))

test('a server’s link is opened by you, and answered once you’re done there', () =>
  at('#/', async (page) => {
    const card = page.locator('[data-request="hub-2"]')
    const opened = page.context().waitForEvent('page')
    await card.getByRole('link', { name: 'Open page' }).click()
    await opened
    assert.ok(await unsent(page, 'respond'))
    await press(card, 'Done there')
    assert.deepEqual((await sent(page, 'respond')).response, { type: 'answers', answers: [['Done']] })
  }))
