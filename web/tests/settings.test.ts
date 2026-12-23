import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'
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

test('the hub settings show while the hub is still working out its version', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/hub`)
    await page.getByRole('heading', { name: 'Signed-in devices' }).waitFor({ timeout: 5000 })
    await page.getByRole('link', { name: 'General' }).waitFor({ timeout: 1000 })
    assert.equal(await page.getByRole('heading', { name: 'Desktop app' }).count(), 0)
  } finally {
    await context.close()
  }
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
      onState: (heard) => ((tell = heard), () => {}),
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
    await page.getByText('https://hub.test').waitFor({ timeout: 5000 })
    await page.getByText('Local runner').waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Change hub' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByRole('button', { name: 'Check now' }).count(), 1)
  })
})

test('the desktop app card stays on the Hub page when the hub is offline', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html?offline=1#/settings/hub`)
    await page.getByRole('heading', { name: 'Hub', exact: true }).waitFor({ timeout: 5000 })
    await page.getByRole('heading', { name: 'Desktop app' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Change hub' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Restart' }).waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Check now' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByRole('heading', { name: 'General' }).count(), 0)
  })
})

async function machinesPage(query = '') {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  await page.goto(`${base}tests/settings/index.html${query}#/settings/machines`)
  await page.getByRole('heading', { name: 'Machines', exact: true }).waitFor({ timeout: 5000 })
  return { context, page }
}

async function opened(page: Page, name: string) {
  await page.getByRole('button', { name, exact: true }).click()
  const panel = page.getByRole('group', { name, exact: true })
  await panel.waitFor({ timeout: 2000 })
  return panel
}

async function choose(page: Page, label: string, item: string) {
  await page.locator(`button[aria-haspopup="menu"][aria-label="${label}"]`).click()
  await page.getByRole('menuitem', { name: item, exact: true }).click()
}

const picked = (page: Page, label: string, text: string) =>
  page
    .locator(`button[aria-haspopup="menu"][aria-label="${label}"]`)
    .filter({ hasText: new RegExp(`^${text}$`) })
    .waitFor({ timeout: 2000 })

const changed = (page: Page, change: Record<string, unknown>) =>
  page.waitForFunction(
    (want) => window.settingsCalls.some((c) => c.op === 'set_settings' && JSON.stringify(c.settings) === want),
    JSON.stringify(change),
  )

test('a sleeping project machine opens to Wake, and a delete asks first', async () => {
  const { context, page } = await machinesPage()
  try {
    const alpha = await opened(page, 'alpha')
    await alpha.getByText('corra-alpha-1 · 1.5 GB of disk used · 1 open thread').waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Wake', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Update runner', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('link', { name: 'Open project', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    await alpha.getByText(/Anything not pushed is lost/).waitFor({ timeout: 1000 })
    assert.equal(await page.evaluate(() => window.settingsCalls.some((c) => c.op === 'destroy_machine')), false)
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'destroy_machine' && c.machine === 'm-alpha'))
    const beta = await opened(page, 'beta')
    await beta.getByRole('button', { name: 'Sleep now', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('a paired computer is listed once, with the project it runs and its own settings', async () => {
  const { context, page } = await machinesPage()
  try {
    assert.equal(await page.getByRole('button', { name: 'laptop', exact: true }).count(), 0, 'its project is not a second row')
    await page.getByText('Your computer, runs laptop').waitFor({ timeout: 1000 })
    const laptop = await opened(page, 'my-laptop')
    await laptop.getByRole('switch', { name: "Use the hub's agent logins", exact: true }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'update_machine' && c.use_hub_logins === true))
    await laptop.getByRole('switch', { name: "Apply Corra's setup on this computer", exact: true }).waitFor({ timeout: 1000 })
    assert.equal(await laptop.getByRole('button', { name: 'Delete machine' }).count(), 0)
    await laptop.getByRole('button', { name: 'Remove from Corra', exact: true }).waitFor({ timeout: 1000 })
    await page.getByRole('button', { name: 'Pair a computer', exact: true }).click()
    await page.getByText('curl -fsSL http://127.0.0.1:7830/pair/ABCD2345 | sh', { exact: true }).waitFor({ timeout: 2000 })
  } finally {
    await context.close()
  }
})

test('machines without a project and temporary machines stay listed and can be deleted', async () => {
  const { context, page } = await machinesPage()
  try {
    await page.getByText(/^Modal · 4 CPUs, 8 GB · until /).waitFor({ timeout: 2000 })
    await opened(page, 'alpha (temporary)')
    const orphan = await opened(page, 'orphan-vm')
    await orphan.getByRole('button', { name: 'Delete machine', exact: true }).waitFor({ timeout: 1000 })
  } finally {
    await context.close()
  }
})

test('the Android phone turns on, takes a size, and is deleted only after a yes', async () => {
  const { context, page } = await machinesPage()
  try {
    const phone = await opened(page, 'Android phone')
    await phone.getByRole('button', { name: 'Turn on', exact: true }).click()
    await changed(page, { phone: true })
    await choose(page, "The phone's size", '4 CPUs, 16 GB')
    await changed(page, { phone_size: '4x16' })
    await picked(page, "The phone's size", '4 CPUs, 16 GB')
    await phone.getByRole('button', { name: 'Turn off', exact: true }).click()
    await phone.getByText('Deletes the phone machine and its apps.').waitFor({ timeout: 1000 })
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

test('the phone waits for the key it runs on and never shows as another machine', async () => {
  const { context, page } = await machinesPage('?phone-key-missing')
  try {
    const phone = await opened(page, 'Android phone')
    assert.equal(await phone.getByRole('button', { name: 'Turn on', exact: true }).isDisabled(), true)
    await phone.getByText('It runs on Agent37: add its key in Accounts first.').waitFor({ timeout: 1000 })
    await page.getByText('orphan-vm').waitFor({ timeout: 1000 })
    assert.equal(await page.getByText('corra-phone-1').count(), 0)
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
    await page.evaluate(() => window.settingsFixture.setConn(false))
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 2000 })
    await page.evaluate(() => window.settingsFixture.setConn(true))
    await rules.waitFor({ timeout: 2000 })
    assert.equal(await rules.inputValue(), 'unsaved shared rules')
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

test('a number setting takes a usual one from its menu or another one typed in', async () => {
  const { context, page } = await machinesPage()
  try {
    await picked(page, 'Sleep when idle', '15 minutes')
    await choose(page, 'Sleep when idle', '30 minutes')
    await changed(page, { idle_minutes: 30 })
    await picked(page, 'Sleep when idle', '30 minutes')

    await choose(page, 'Sleep when idle', 'Another number…')
    const field = page.getByRole('textbox', { name: 'Sleep when idle' })
    await field.fill('1441')
    await field.press('Enter')
    await page.getByText('A whole number of minutes from 1 to 1440 (24 hours).').waitFor({ timeout: 2000 })
    await field.press('Escape')
    await picked(page, 'Sleep when idle', '30 minutes')
    assert.equal(await page.getByText('A whole number of minutes from 1 to 1440 (24 hours).').count(), 0)

    await choose(page, 'Sleep when idle', 'Another number…')
    await field.fill('45')
    await field.blur()
    await changed(page, { idle_minutes: 45 })
    await picked(page, 'Sleep when idle', '45 minutes')

    await choose(page, 'Temporary machines per project', '5 a project')
    await changed(page, { max_temporary_machines_per_project: 5 })
    await choose(page, 'Temporary machines in total', '10 in all')
    await changed(page, { max_temporary_machines_total: 10 })
  } finally {
    await context.close()
  }
})

test('switching settings sections resets the scroll position', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 500 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/machines`)
    await page.getByRole('heading', { name: 'Machines', exact: true }).waitFor({ timeout: 5000 })
    const scrolled = await page.evaluate(() => {
      const root = document.getElementById('root')
      if (root) {
        root.style.display = 'flex'
        root.style.flexDirection = 'column'
        root.style.height = '100vh'
      }
      const el = document.querySelector('div.overflow-y-auto')
      if (!el) return false
      el.scrollTop = 500
      return el.scrollTop > 0
    })
    assert.equal(scrolled, true)
    await page.getByRole('link', { name: 'General', exact: true }).first().click()
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 3000 })
    await page.waitForFunction(() => document.querySelector('div.overflow-y-auto')?.scrollTop === 0, undefined, {
      timeout: 3000,
    })
  } finally {
    await context.close()
  }
})

test('a link to the old Keys page opens Accounts', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/keys`)
    await page.getByRole('heading', { name: 'Accounts', exact: true }).waitFor({ timeout: 5000 })
  } finally {
    await context.close()
  }
})

test('the compaction settings say what each agent does with them', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/threads`)
    await page.getByRole('button', { name: 'Compact long threads', expanded: false }).first().click()
    const says = (agent: string, text: string) =>
      page
        .locator('dt', { hasText: agent })
        .locator('xpath=following-sibling::dd[1]')
        .and(page.getByText(text, { exact: true }))
        .waitFor({ timeout: 5000 })
    const full = 'when its context is nearly full'
    const idle = ', and when idle over 200,000 tokens'
    await says('Claude Code', full + idle)
    await says('Antigravity', full)

    await choose(page, 'Compact long threads', 'At 1M tokens')
    await says('Claude Code', `at 1,000,000 tokens${idle}`)
    await says('Codex', `at 784,800 tokens, its highest${idle}`)
    await says('OpenCode', `${full}, as it takes no custom size`)

    await choose(page, 'Compact long threads', 'Another number…')
    const field = page.getByRole('textbox', { name: 'Compact long threads' })
    await field.fill('150k')
    await field.press('Enter')
    await says('Claude Code', `at 150,000 tokens${idle}`)

    await choose(page, 'Compact idle threads', 'Never')
    await says('Claude Code', 'at 150,000 tokens')
    await choose(page, 'Compact idle threads', 'Over 400k tokens')
    await says('Claude Code', 'at 150,000 tokens, and when idle over 400,000 tokens')

    await choose(page, 'Compact long threads', 'Never')
    await says('OpenCode', 'never when long')
  } finally {
    await context.close()
  }
})

test('saving shared rules, the git identity and a key each say Saved', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  const saved = (panel: Locator) => panel.getByRole('status').filter({ hasText: 'Saved' }).waitFor({ timeout: 3000 })
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = await opened(page, 'Shared rules')
    await rules.getByRole('textbox').fill('saved rules')
    await rules.getByRole('button', { name: 'Save' }).click()
    await saved(rules)
    const git = await opened(page, 'Git identity')
    await git.getByLabel('Name').fill('Ada')
    await git.getByRole('button', { name: 'Save', exact: true }).click()
    await saved(git)
    await changed(page, { git_identity: { name: 'Ada', email: '' } })

    await page.goto(`${base}tests/settings/index.html#/settings/accounts`)
    const exa = await opened(page, 'Exa')
    await exa.getByLabel('Exa API key').fill('exa-test-key')
    await exa.getByRole('button', { name: 'Save', exact: true }).click()
    await saved(exa)
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'set_secret' && c.name === 'exa.api_key'))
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

test('one check covers the hub and the app, and each offers its own update', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html#/settings/hub`)
    await page.getByText('Not checked yet').waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Check now' }).click()
    await page.waitForFunction(() => [...document.querySelectorAll('span')].filter((e) => e.textContent === 'Up to date').length >= 2)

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
