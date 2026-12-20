import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const slowHub = path.join(web, 'tests', 'settings', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'settings'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'slow-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? slowHub : null),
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

test('the hub settings show while the hub is still working out its version', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/hub`)
    await page.getByRole('heading', { name: /^Devices/ }).waitFor({ timeout: 5000 })
    await page.getByRole('link', { name: 'General' }).waitFor({ timeout: 1000 })
    assert.equal(await page.getByRole('heading', { name: 'Desktop app' }).count(), 0)
  } finally {
    await context.close()
  }
})

const installDesktopBridge = () => {
  const listen = () => () => {}
  window.corraDesktop = {
    info: async () => ({ version: '2026.12.17-120000-abcdef0', platform: 'linux' }),
    hubs: {
      list: async () => [],
      active: async () => ({ id: 'hub-1', name: 'Test hub', url: 'https://hub.test' }),
      add: async () => ({ id: 'hub-1', name: 'Test hub', url: 'https://hub.test' }),
      switch: async () => ({ id: 'hub-1', name: 'Test hub', url: 'https://hub.test' }),
      remove: async () => true,
    },
    auth: { setToken: async () => true },
    local: {
      state: async () => null,
      open: async () => {},
      send: async () => {},
      close: async () => {},
      onLine: listen,
      onConnected: listen,
      onChanged: listen,
    },
    runner: {
      status: async () => ({ installed: true, running: false, socketReachable: false }),
      pair: async () => ({ machineId: 'm1', name: 'laptop', hubUrl: 'https://hub.test', service: false }),
      start: async () => {},
      restart: async () => {},
      claimAutoPair: async () => false,
      autoPairFailed: async () => false,
    },
    updates: {
      state: async () => ({ status: 'idle', currentVersion: '2026.12.17-120000-abcdef0' }),
      check: async () => ({ status: 'up_to_date', currentVersion: '2026.12.17-120000-abcdef0' }),
      install: async () => ({ status: 'up_to_date', currentVersion: '2026.12.17-120000-abcdef0' }),
      onState: listen,
    },
    windows: {
      popOutThread: async () => false,
      setActiveThread: async () => false,
      notify: async () => false,
      setTrayStats: async () => false,
    },
    omarchy: { theme: async () => null, onTheme: listen },
    onNavigate: listen,
  }
}

async function withDesktopPage(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  await context.addInitScript(installDesktopBridge)
  const page = await context.newPage()
  try {
    await run(page)
  } finally {
    await context.close()
  }
}

test('the desktop app card is on the Hub page and not on General', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html#/settings/general`)
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByRole('heading', { name: 'Desktop app' }).count(), 0)
    await page.goto(`${base}tests/settings/index.html#/settings/hub`)
    await page.getByRole('heading', { name: 'Desktop app' }).waitFor({ timeout: 5000 })
    await page.getByRole('heading', { name: 'Hub version' }).waitFor({ timeout: 5000 })
    await page.getByText('https://hub.test').waitFor({ timeout: 5000 })
    await page.getByText('Local runner').waitFor({ timeout: 5000 })
    await page.getByText('App version').waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Change hub' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Check now' }).waitFor({ timeout: 5000 })
  })
})

test('the desktop app card stays on the Hub page when the hub is offline', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html?offline=1#/settings/hub`)
    await page.getByRole('heading', { name: 'Hub', exact: true }).waitFor({ timeout: 5000 })
    await page.getByRole('heading', { name: 'Desktop app' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Change hub' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Restart' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByRole('heading', { name: 'Hub version' }).count(), 0)
    assert.equal(await page.getByRole('heading', { name: 'General' }).count(), 0)
  })
})

async function machinesPage() {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  await page.goto(`${base}tests/settings/index.html#/settings/machines`)
  await page.getByRole('heading', { name: 'Machines', exact: true }).waitFor({ timeout: 5000 })
  return { context, page }
}

test('a project row shows its machine state and its actions', async () => {
  const { context, page } = await machinesPage()
  try {
    const projects = page.locator('section').filter({ has: page.getByRole('heading', { name: /^Projects/ }) })
    const alpha = projects
      .locator('div.flex.flex-wrap.px-4')
      .filter({ has: page.getByRole('link', { name: 'alpha', exact: true }) })
      .first()
    await alpha.getByText('Asleep', { exact: true }).waitFor({ timeout: 2000 })
    await alpha.getByText(/Modal · corra-alpha-1/).waitFor({ timeout: 2000 })
    await alpha.getByRole('link', { name: 'alpha', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('link', { name: 'Settings', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Wake', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Update runner', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).waitFor({ timeout: 1000 })
    const beta = projects
      .locator('div.flex.flex-wrap.px-4')
      .filter({ has: page.getByRole('link', { name: 'beta', exact: true }) })
      .first()
    await beta.getByText('Awake', { exact: true }).waitFor({ timeout: 2000 })
    await beta.getByRole('button', { name: 'Sleep now', exact: true }).waitFor({ timeout: 1000 })
    await beta.getByRole('button', { name: 'Delete machine', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('paired computers have their own section and settings', async () => {
  const { context, page } = await machinesPage()
  try {
    const paired = page.locator('section').filter({ has: page.getByRole('heading', { name: /^Paired computers/ }) })
    await paired.waitFor({ timeout: 2000 })
    const laptop = paired.locator('div.flex.flex-wrap.px-4').filter({ hasText: 'my-laptop' }).first()
    await laptop.getByText('Awake', { exact: true }).waitFor({ timeout: 2000 })
    await laptop.getByRole('button', { name: 'Update runner', exact: true }).waitFor({ timeout: 1000 })
    await laptop.getByRole('button', { name: 'Remove', exact: true }).waitFor({ timeout: 1000 })
    await laptop.getByRole('button', { name: 'Options', exact: true }).click()
    await paired.getByRole('switch', { name: "Use the hub's agent logins", exact: true }).waitFor({ timeout: 1000 })
    await paired.getByRole('switch', { name: "Apply Corra's setup on this computer", exact: true }).waitFor({ timeout: 1000 })
    await paired.getByRole('button', { name: 'Pair a computer', exact: true }).click()
    await paired.getByText('ABCD-2345', { exact: true }).waitFor({ timeout: 2000 })
    await paired.getByText(/corra-runner pair --hub/).waitFor({ timeout: 2000 })
  } finally {
    await context.close()
  }
})

test('machines without a project and temporary machines stay listed', async () => {
  const { context, page } = await machinesPage()
  try {
    const other = page.locator('section').filter({ has: page.getByRole('heading', { name: /^Other machines/ }) })
    await other.waitFor({ timeout: 2000 })
    const temp = other.locator('div.flex.flex-wrap.px-4').filter({ hasText: 'corra-alpha-tmp' }).first()
    await temp.getByText('Temporary', { exact: true }).waitFor({ timeout: 2000 })
    await temp.getByRole('button', { name: 'Delete', exact: true }).waitFor({ timeout: 1000 })
    const orphan = other.locator('div.flex.flex-wrap.px-4').filter({ hasText: 'orphan-vm' }).first()
    await orphan.getByText(/Modal/).waitFor({ timeout: 2000 })
    await orphan.getByRole('button', { name: 'Delete', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('the Android phone switch turns the hub phone on and offers its size', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/general`)
    const toggle = page.getByRole('switch', { name: 'Android phone', exact: true })
    await toggle.waitFor({ timeout: 5000 })
    assert.equal(await toggle.getAttribute('aria-checked'), 'false')
    assert.equal(await page.getByRole('button', { name: "The phone's size", exact: true }).count(), 0)
    await toggle.click()
    const size = page.getByRole('button', { name: "The phone's size", exact: true })
    await size.waitFor({ timeout: 2000 })
    await page.waitForFunction(() =>
      window.settingsCalls.some((c) => c.op === 'set_settings' && (c.settings as { phone?: boolean }).phone === true),
    )
    assert.equal(await toggle.getAttribute('aria-checked'), 'true')
    await size.click()
    await page.getByRole('menuitem', { name: '4 CPUs, 16 GB', exact: true }).click()
    await page.waitForFunction(() =>
      window.settingsCalls.some((c) => c.op === 'set_settings' && (c.settings as { phone_size?: string }).phone_size === '4x16'),
    )
    await page.getByText('4 CPUs, 16 GB', { exact: true }).waitFor({ timeout: 2000 })
  } finally {
    await context.close()
  }
})

test('shared rules keep unsaved text across tab switches and hub reconnects', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByLabel('Shared rules')
    await rules.waitFor({ timeout: 5000 })
    await rules.fill('unsaved shared rules')
    await page.getByRole('link', { name: 'General', exact: true }).first().click()
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 2000 })
    await page.getByRole('link', { name: 'Agents', exact: true }).first().click()
    await rules.waitFor({ timeout: 2000 })
    assert.equal(await rules.inputValue(), 'unsaved shared rules')
    await rules.locator('..').getByRole('button', { name: 'Save' }).waitFor({ timeout: 1000 })
    await page.evaluate(() => window.settingsFixture.setConn(false))
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 2000 })
    await page.evaluate(() => window.settingsFixture.setConn(true))
    await rules.waitFor({ timeout: 2000 })
    assert.equal(await rules.inputValue(), 'unsaved shared rules')
  } finally {
    await context.close()
  }
})

test('finishing a shared rules save does not overwrite newer edits', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByLabel('Shared rules')
    await rules.waitFor({ timeout: 5000 })
    const save = rules.locator('..').getByRole('button', { name: 'Save' })
    await page.evaluate(() => {
      window.settingsRules.hold = true
    })
    await rules.fill('first rules')
    await save.click()
    await page.waitForFunction(() =>
      window.settingsCalls.some((c) => c.op === 'set_settings' && (c.settings as { agent_rules?: string })?.agent_rules === 'first rules'),
    )
    await rules.fill('second rules')
    await page.evaluate(async () => {
      window.settingsRules.release()
      await new Promise((resolve) => setTimeout(resolve, 50))
    })
    assert.equal(await rules.inputValue(), 'second rules')
    await save.waitFor({ timeout: 1000 })
    await page.evaluate(() => {
      window.settingsRules.hold = false
    })
    await save.click()
    await page.waitForFunction(() =>
      window.settingsCalls.some((c) => c.op === 'set_settings' && (c.settings as { agent_rules?: string })?.agent_rules === 'second rules'),
    )
    await save.waitFor({ state: 'hidden', timeout: 2000 })
  } finally {
    await context.close()
  }
})
