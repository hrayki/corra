import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { UpdateState } from '../src/lib/bridge.ts'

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

const installDesktopBridge = () => {
  const listen = () => () => {}
  let update: UpdateState = { status: 'idle', currentVersion: 'v0.17.0' }
  let tell: ((state: UpdateState) => void) | undefined
  const move = (status: UpdateState['status']) => {
    update = { ...update, status, availableVersion: status === 'up_to_date' ? undefined : 'v0.18.0' }
    tell?.(update)
    return update
  }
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
      state: async () => update,
      check: async () => move(location.search.includes('updates') ? 'available' : 'up_to_date'),
      install: async () => {
        window.appInstalls = (window.appInstalls ?? 0) + 1
        return move('downloading')
      },
      follow: async () => update,
      onState: (heard) => ((tell = heard), () => {}),
      onSwapped: listen,
    },
    downloads: {
      list: async () => [],
      start: async () => {},
      cancel: async () => {},
      opens: async () => false,
      open: async () => '',
      show: async () => '',
      onChanged: listen,
    },
    windows: {
      popOutThread: async () => false,
      setActiveThread: async () => false,
      notify: async () => false,
      setTrayStats: async () => false,
      press: async () => {},
      edit: async () => {},
      onEditMenu: listen,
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

test('Desktop can change its hub and restart its runner while the hub is offline', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html?offline=1#/settings/hub`)
    await page.getByRole('button', { name: 'Change hub' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Restart' }).waitFor({ timeout: 5000 })
  })
})

async function machinesPage() {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  await page.goto(`${base}tests/settings/index.html#/settings/machines`)
  await page.getByRole('heading', { name: 'Machines', exact: true }).waitFor({ timeout: 5000 })
  return { context, page }
}

async function opened(page: Page, name: string) {
  await page.getByRole('button', { name, exact: true }).click()
  const panel = page.getByRole('group', { name, exact: true })
  await panel.waitFor({ timeout: 2000 })
  return panel
}

const changed = (page: Page, change: Record<string, unknown>) =>
  page.waitForFunction(
    (want) => window.settingsCalls.some((c) => c.op === 'set_settings' && JSON.stringify(c.settings) === want),
    JSON.stringify(change),
  )

test('a sleeping project machine opens to Wake, and a delete asks first', async () => {
  const { context, page } = await machinesPage()
  try {
    const alpha = await opened(page, 'alpha')
    await alpha.getByRole('button', { name: 'Wake', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    assert.equal(await page.evaluate(() => window.settingsCalls.some((c) => c.op === 'destroy_machine')), false)
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    await alpha.getByRole('button', { name: 'Delete anyway', exact: true }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'destroy_machine' && c.machine === 'm-alpha' && c.anyway))
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).waitFor({ timeout: 1000 })
    const beta = await opened(page, 'beta')
    await beta.getByRole('button', { name: 'Sleep now', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('machines without a project and temporary machines stay listed and can be deleted', async () => {
  const { context, page } = await machinesPage()
  try {
    await opened(page, 'alpha (temporary)')
    const orphan = await opened(page, 'orphan-vm')
    await orphan.getByRole('button', { name: 'Delete machine', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('the Android phone turns on, and is deleted only after a yes', async () => {
  const { context, page } = await machinesPage()
  try {
    const phone = await opened(page, 'Android phone')
    await phone.getByRole('button', { name: 'Turn on', exact: true }).click()
    await changed(page, { phone: true })
    await phone.getByRole('button', { name: 'Turn off', exact: true }).click()
    assert.equal(
      await page.evaluate(() => window.settingsCalls.some((c) => (c.settings as { phone?: boolean } | undefined)?.phone === false)),
      false,
    )
    await phone.getByRole('button', { name: 'Turn off and delete it', exact: true }).click()
    await changed(page, { phone: false })
  } finally {
    await context.close()
  }
})

test('shared rules keep unsaved text across tab switches and hub reconnects', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByRole('textbox', { name: 'Shared rules' })
    await page.getByRole('button', { name: 'Shared rules' }).click()
    await rules.waitFor({ timeout: 5000 })
    await rules.fill('unsaved shared rules')
    await page.getByRole('link', { name: 'General', exact: true }).first().click()
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 2000 })
    await page.getByRole('link', { name: 'Agents', exact: true }).first().click()
    await rules.waitFor({ timeout: 2000 })
    assert.equal(await rules.inputValue(), 'unsaved shared rules')
    await rules.locator('..').getByRole('button', { name: 'Save' }).waitFor({ timeout: 1000 })
    await rules.evaluate((el) => el.setAttribute('data-same', ''))
    for (const up of [false, true]) {
      await page.evaluate((v) => window.settingsFixture.setConn(v), up)
      assert.equal(await page.locator('[data-same]').inputValue(), 'unsaved shared rules')
    }
  } finally {
    await context.close()
  }
})

test('rules changed somewhere else show here, and never replace unsaved text', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByRole('textbox', { name: 'Shared rules' })
    await page.getByRole('button', { name: 'Shared rules' }).click()
    await rules.waitFor({ timeout: 5000 })
    const save = rules.locator('..').getByRole('button', { name: 'Save' })
    await page.evaluate(() => window.settingsFixture.setRules('from another device'))
    assert.equal(await rules.inputValue(), 'from another device')
    assert.equal(await save.count(), 0, 'Save would put the old rules back')
    await rules.fill('typed here')
    await page.evaluate(() => window.settingsFixture.setRules('changed again'))
    assert.equal(await rules.inputValue(), 'typed here')
    await save.waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('finishing a shared rules save does not overwrite newer edits', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByRole('textbox', { name: 'Shared rules' })
    await page.getByRole('button', { name: 'Shared rules' }).click()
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
      await new Promise((resolve) => requestAnimationFrame(resolve))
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

test('a trashed thread is restored in one click and deleted only after a second', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/threads`)
    const trash = await opened(page, 'In the trash')
    await trash.getByRole('button', { name: 'Delete forever' }).click()
    assert.equal(await page.evaluate(() => window.settingsCalls.some((c) => c.op === 'delete_thread')), false)
    await trash.getByRole('button', { name: 'Delete forever' }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'delete_thread' && c.thread === 't-trashed'))
    await trash.getByRole('button', { name: 'Restore' }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'update_thread' && c.hidden === false))
  } finally {
    await context.close()
  }
})

test('one check finds the updates of the hub and of the app, and each installs its own', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html?updates=1#/settings/hub`)
    await page.getByRole('button', { name: 'Check now' }).click()
    await page.getByRole('button', { name: 'Update app' }).click()
    await page.waitForFunction(() => window.appInstalls === 1)
    await page.getByRole('button', { name: 'Update hub' }).click()
    await page.getByRole('button', { name: 'Update now' }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'switch_hub' && c.version === 'v0.18.0'))
  })
})

test('every settings page fits a 320px wide screen without sideways scrolling', async () => {
  const context = await browser.newContext({ viewport: { width: 320, height: 900 } })
  const page = await context.newPage()
  try {
    const pages: [string, string][] = [
      ['general', 'General'],
      ['accounts', 'Accounts'],
      ['agents', 'Agents'],
      ['threads', 'Threads'],
      ['machines', 'Machines'],
      ['hub', 'Hub'],
    ]
    for (const [pageKey, heading] of pages) {
      await page.goto(`${base}tests/settings/index.html#/settings/${pageKey}`)
      await page.getByRole('heading', { name: heading, exact: true, level: 1 }).waitFor({ timeout: 5000 })
      const folds = page.locator('button[aria-expanded="false"]:not([aria-haspopup])')
      while (await folds.count()) await folds.first().dispatchEvent('click')
      const widths = await page.evaluate(() => {
        const pane = document.querySelector('div.overflow-y-auto')
        return {
          doc: document.documentElement.scrollWidth,
          paneScroll: pane?.scrollWidth ?? 0,
          paneClient: pane?.clientWidth ?? 0,
        }
      })
      assert.ok(widths.doc <= 320, `${pageKey} document is ${widths.doc}px wide`)
      assert.ok(widths.paneScroll <= widths.paneClient + 1, `${pageKey} pane scrolls sideways: ${JSON.stringify(widths)}`)
    }
  } finally {
    await context.close()
  }
})

test('a variable added in Settings is saved and listed', async () => {
  const page = await browser.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/accounts`)
    await page.getByRole('button', { name: 'Add a variable' }).click()
    await page.getByRole('textbox', { name: 'Variable name' }).fill('SHOP_KEY')
    await page.getByLabel('Value', { exact: true }).fill('secret')
    await page.getByRole('button', { name: 'Add', exact: true }).click()
    await page.getByRole('button', { name: /SHOP_KEY/ }).waitFor()
    const saved = await page.evaluate(() => window.settingsCalls.filter((c) => c.op === 'set_env'))
    assert.deepEqual(saved, [{ op: 'set_env', label: 'SHOP_KEY', var: 'SHOP_KEY', value: 'secret' }])
  } finally {
    await page.close()
  }
})
