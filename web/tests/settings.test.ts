import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page } from 'playwright'
import type { UpdateState } from '../src/lib/bridge.ts'
import type { AgentAccount } from '../src/proto/AgentAccount.ts'
import type { AgentUpdate } from '../src/proto/AgentUpdate.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { Server } from '../src/proto/Server.ts'
import { answers, becomes, refusing, says, sent, unsent } from './hub.ts'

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
    (want) => window.heard.some((c) => c.op === 'set_settings' && JSON.stringify(c.settings) === want),
    JSON.stringify(change),
  )

test('a sleeping project machine opens to Wake, and a delete asks first', async () => {
  const { context, page } = await machinesPage()
  try {
    const alpha = await opened(page, 'alpha')
    await alpha.getByRole('button', { name: 'Wake', exact: true }).waitFor({ timeout: 1000 })
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    assert.equal(await page.evaluate(() => window.heard.some((c) => c.op === 'destroy_machine')), false)
    await alpha.getByRole('button', { name: 'Delete machine', exact: true }).click()
    await alpha.getByRole('button', { name: 'Delete anyway', exact: true }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'destroy_machine' && c.machine === 'm-alpha' && c.anyway))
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
      await page.evaluate(() => window.heard.some((c) => (c.settings as { phone?: boolean } | undefined)?.phone === false)),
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
      window.heard.some((c) => c.op === 'set_settings' && (c.settings as { agent_rules?: string })?.agent_rules === 'first rules'),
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
      window.heard.some((c) => c.op === 'set_settings' && (c.settings as { agent_rules?: string })?.agent_rules === 'second rules'),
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
    assert.equal(await page.evaluate(() => window.heard.some((c) => c.op === 'delete_thread')), false)
    await trash.getByRole('button', { name: 'Delete forever' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'delete_thread' && c.thread === 't-trashed'))
    await trash.getByRole('button', { name: 'Restore' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'update_thread' && c.hidden === false))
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
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'switch_hub' && c.version === 'v0.18.0'))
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
    const saved = await page.evaluate(() => window.heard.filter((c) => c.op === 'set_env'))
    assert.deepEqual(saved, [{ op: 'set_env', label: 'SHOP_KEY', var: 'SHOP_KEY', value: 'secret' }])
  } finally {
    await page.close()
  }
})

const fakePush = () => {
  let permission: NotificationPermission = 'default'
  Object.defineProperty(Notification, 'permission', { get: () => permission })
  Notification.requestPermission = async () => (permission = 'granted')
  let subscribed: PushSubscription | null = null
  const subscription = (key: BufferSource) =>
    ({
      options: { applicationServerKey: key, userVisibleOnly: true },
      toJSON: () => ({ endpoint: 'https://push.test/1', keys: { p256dh: 'p256dh', auth: 'auth' } }),
      unsubscribe: async () => {
        subscribed = null
        return true
      },
    }) as unknown as PushSubscription
  PushManager.prototype.getSubscription = async () => subscribed
  PushManager.prototype.subscribe = async (options) => (subscribed = subscription(options!.applicationServerKey as BufferSource))
}

async function onSettings(at: string, run: (page: Page) => Promise<void>) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 1200 } })
  await page.addInitScript(fakePush)
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/${at}`)
    await run(page)
  } finally {
    await page.close()
  }
}

const section = (page: Page, title: string) => page.locator('section', { has: page.getByRole('heading', { name: title, exact: true }) })

const press = (within: Page | Locator, name: string) => within.getByRole('button', { name, exact: true }).click()

const gone = (what: Locator) => what.waitFor({ state: 'detached' })

test('a refused variable stays in its form, and a removed one leaves the list', () =>
  onSettings('accounts', async (page) => {
    await press(page, 'Add a variable')
    const name = page.getByRole('textbox', { name: 'Variable name' })
    const value = page.getByLabel('Value', { exact: true })
    await name.fill('SHOP_KEY')
    await value.fill('secret')
    await refusing(page, 'set_env', async (why) => {
      await press(page, 'Add')
      await page.getByText(why).waitFor()
      assert.deepEqual([await name.inputValue(), await value.inputValue()], ['SHOP_KEY', 'secret'])
    })
    await press(page, 'Add')
    await gone(name)

    assert.deepEqual(await sent(page, 'list_env'), { op: 'list_env' })
    const row = await opened(page, 'SHOP_KEY')
    await press(row, 'Remove')
    assert.ok(await unsent(page, 'delete_env'))
    await refusing(page, 'delete_env', async (why) => {
      await press(row, 'Remove')
      await row.getByText(why).waitFor()
    })
    await press(row, 'Remove')
    assert.deepEqual(await sent(page, 'delete_env'), { op: 'delete_env', key: 'e0' })
    await gone(page.getByRole('button', { name: 'SHOP_KEY' }))
  }))

test('a key is saved, replaced and removed, and a refused one stays typed', () =>
  onSettings('accounts', async (page) => {
    assert.deepEqual(await sent(page, 'list_secrets'), { op: 'list_secrets' })
    const exa = await opened(page, 'Exa')
    const field = exa.getByLabel('Exa API key')
    await field.fill('mistyped')
    await refusing(page, 'set_secret', async (why) => {
      await press(exa, 'Save')
      await exa.getByText(why).waitFor()
      assert.equal(await field.inputValue(), 'mistyped')
    })
    await field.fill('exa-key')
    await press(exa, 'Save')
    assert.deepEqual(await sent(page, 'set_secret'), { op: 'set_secret', name: 'exa.api_key', value: 'exa-key' })
    await gone(field)

    await press(exa, 'Replace')
    await press(exa, 'Remove')
    assert.ok(await unsent(page, 'delete_secret'))
    await refusing(page, 'delete_secret', async (why) => {
      await press(exa, 'Remove key')
      await exa.getByText(why).waitFor()
    })
    await press(exa, 'Remove key')
    assert.deepEqual(await sent(page, 'delete_secret'), { op: 'delete_secret', name: 'exa.api_key' })
    await exa.getByRole('button', { name: 'Add', exact: true }).waitFor()
  }))

test('a cloud provider connects once its key is saved, and goes with its key', () =>
  onSettings('accounts', async (page) => {
    await press(page, 'Add a provider')
    await page.getByRole('menuitem', { name: 'Daytona' }).click()
    const daytona = page.getByRole('group', { name: 'Daytona', exact: true })
    await daytona.getByLabel('Daytona API key').fill('day-key')
    await press(daytona, 'Save')
    assert.deepEqual(await sent(page, 'set_secret'), { op: 'set_secret', name: 'daytona.api_key', value: 'day-key' })
    await sent(page, 'list_providers')
    await page.waitForFunction(() => window.settingsFixture.connected('daytona'))

    await press(daytona, 'Remove')
    await refusing(page, 'delete_secret', async (why) => {
      await press(daytona, 'Remove')
      await daytona.getByText(why).waitFor()
    })
    await press(daytona, 'Remove')
    assert.deepEqual(await sent(page, 'delete_secret'), { op: 'delete_secret', name: 'daytona.api_key' })
    await gone(daytona)
  }))

const account = (a: Partial<AgentAccount>): AgentAccount => ({
  id: 'work',
  agent: 'claude',
  name: 'Work',
  key: 'claude.token',
  ready: true,
  ...a,
})

test('another account is added, gets a new token and is removed, and a refusal keeps what was typed', () =>
  onSettings('accounts', async (page) => {
    const claude = await opened(page, 'Claude Code')
    await claude.getByRole('button', { name: 'Add', exact: true }).last().click()
    const name = claude.getByRole('textbox', { name: 'Account name' })
    const token = claude.getByLabel('Token from claude setup-token')
    await name.fill('Work')
    await token.fill('first-token')
    await refusing(page, 'add_account', async (why) => {
      await press(claude, 'Save')
      await claude.getByText(why).waitFor()
      assert.deepEqual([await name.inputValue(), await token.inputValue()], ['Work', 'first-token'])
    })
    await press(claude, 'Save')
    assert.deepEqual(await sent(page, 'add_account'), {
      op: 'add_account',
      agent: 'claude',
      name: 'Work',
      key: 'claude.token',
      value: 'first-token',
    })
    await gone(name)
    await says(page, { t: 'accounts', accounts: [account({})] })

    await press(claude, 'Replace')
    await token.fill('second-token')
    await refusing(page, 'change_account', async (why) => {
      await press(claude, 'Save')
      await claude.getByText(why).waitFor()
      assert.equal(await token.inputValue(), 'second-token')
    })
    await press(claude, 'Save')
    assert.deepEqual(await sent(page, 'change_account'), { op: 'change_account', account: 'work', value: 'second-token' })
    await gone(token)

    await press(claude, 'Remove')
    assert.ok(await unsent(page, 'remove_account'))
    await refusing(page, 'remove_account', async (why) => {
      await press(claude, 'Remove account')
      await claude.getByText(why).waitFor()
    })
    await press(claude, 'Remove account')
    assert.deepEqual(await sent(page, 'remove_account'), { op: 'remove_account', account: 'work' })
    await says(page, { t: 'accounts', accounts: [] })
    await gone(claude.getByText('Work', { exact: true }))
  }))

test('another ChatGPT account signs in with a code, and that can be called off', () =>
  onSettings('accounts', async (page) => {
    const codex = await opened(page, 'Codex')
    await codex.getByRole('button', { name: 'Add', exact: true }).last().click()
    await codex.getByRole('textbox', { name: 'Account name' }).fill('Team')
    await press(codex, 'Sign in with ChatGPT')
    assert.deepEqual(await sent(page, 'add_account'), { op: 'add_account', agent: 'codex', name: 'Team', key: 'codex.chatgpt' })
    const team = account({ id: 'team', agent: 'codex', name: 'Team', key: 'codex.chatgpt', ready: false })
    await says(page, { t: 'accounts', accounts: [team] })
    const signIn = codex.getByRole('button', { name: 'Sign in', exact: true }).last()
    await refusing(page, 'sign_in_account', async (why) => {
      await signIn.click()
      await codex.getByText(why).waitFor()
    })
    await signIn.click()
    assert.deepEqual(await sent(page, 'sign_in_account'), { op: 'sign_in_account', account: 'team' })
    const code = { state: 'waiting', url: 'https://chat.test/device', code: 'TEAM-42', expires_at: Date.now() + 600_000 } as const
    await says(page, { t: 'accounts', accounts: [{ ...team, sign_in: code }] })
    await codex.getByText('TEAM-42').waitFor()
    await press(codex, 'Cancel')
    assert.deepEqual(await sent(page, 'sign_in_account'), { op: 'sign_in_account', account: 'team', cancel: true })
  }))

test('GitHub, ChatGPT and Grok sign in with a code, which can be called off, and sign out after a yes', () =>
  onSettings('accounts', async (page) => {
    const expires_at = Date.now() + 600_000
    const services = [
      {
        name: 'GitHub',
        asks: { op: 'github_auth' },
        starts: { op: 'github_sign_in' },
        cancels: { op: 'github_cancel_sign_in' },
        ends: { op: 'github_sign_out' },
        code: { state: 'waiting', user_code: 'CODE-42', verification_uri: 'https://code.test/device', expires_at },
        signedIn: { t: 'github_auth', auth: { state: 'signed_in', login: 'octo' } },
      },
      {
        name: 'Codex',
        asks: { op: 'plan_auth', agent: 'codex' },
        starts: { op: 'plan_sign_in', agent: 'codex' },
        cancels: { op: 'plan_cancel_sign_in', agent: 'codex' },
        ends: { op: 'plan_sign_out', agent: 'codex' },
        code: { state: 'waiting', code: 'CODE-42', url: 'https://chat.test/device', expires_at },
        signedIn: { t: 'plan_auth', agent: 'codex', auth: { state: 'signed_in', email: 'octo@mail.test' } },
      },
      {
        name: 'Grok Build',
        asks: { op: 'plan_auth', agent: 'grok' },
        starts: { op: 'plan_sign_in', agent: 'grok' },
        cancels: { op: 'plan_cancel_sign_in', agent: 'grok' },
        ends: { op: 'plan_sign_out', agent: 'grok' },
        code: { state: 'waiting', code: 'CODE-42', url: 'https://x.test/device', expires_at },
        signedIn: { t: 'plan_auth', agent: 'grok', auth: { state: 'signed_in', email: 'octo@mail.test' } },
      },
    ] as const
    for (const { asks } of services) assert.deepEqual(await sent(page, asks.op), asks)
    for (const { name, asks, starts, cancels, ends, code, signedIn } of services) {
      const service = await opened(page, name)
      const signIn = (name === 'GitHub' ? section(page, 'Services') : service).getByRole('button', { name: 'Sign in', exact: true })
      await refusing(page, starts.op, async (why) => {
        await signIn.click()
        await page.getByText(why).waitFor()
      })
      await answers(page, starts.op, code)
      await signIn.click()
      assert.deepEqual(await sent(page, starts.op), starts)
      await service.getByText('CODE-42').waitFor()
      await press(service, 'Cancel')
      assert.deepEqual(await sent(page, cancels.op), cancels)
      await gone(service.getByText('CODE-42'))

      await says(page, signedIn)
      await press(service, 'Sign out')
      assert.ok(await unsent(page, ends.op))
      await refusing(page, ends.op, async (why) => {
        await press(service, 'Sign out')
        await page.getByText(why).waitFor()
      })
      await press(service, 'Sign out')
      assert.deepEqual(await sent(page, ends.op), ends)
      await signIn.waitFor()
      assert.ok(await unsent(page, asks.op), `${asks.op} was asked again`)
    }
  }))

test('a project machine wakes, updates its runner and sleeps, and says why it could not', () =>
  onSettings('machines', async (page) => {
    const alpha = await opened(page, 'alpha')
    await refusing(page, 'wake_project', async (why) => {
      await press(alpha, 'Wake')
      await page.getByText(why).waitFor()
    })
    await press(alpha, 'Wake')
    assert.deepEqual(await sent(page, 'wake_project'), { op: 'wake_project', project: 'p-alpha' })
    await gone(page.getByRole('alert'))
    await becomes(page, 'machine', 'm-alpha', { status: 'connected' })

    await refusing(page, 'update_runner', async (why) => {
      await press(alpha, 'Update runner')
      await page.getByText(why).waitFor()
    })
    await press(alpha, 'Update runner')
    assert.deepEqual(await sent(page, 'update_runner'), { op: 'update_runner', machine: 'm-alpha' })
    await becomes(page, 'machine', 'm-alpha', { updating: { state: 'updating' } })
    await gone(alpha.getByRole('button', { name: 'Update runner' }))
    await becomes(page, 'machine', 'm-alpha', { updating: { state: 'failed', error: 'its disk is full' } })
    await alpha.getByText('its disk is full').waitFor()
    await press(alpha, 'Try again')
    assert.deepEqual(await sent(page, 'update_runner'), { op: 'update_runner', machine: 'm-alpha' })

    await refusing(page, 'sleep_project', async (why) => {
      await press(alpha, 'Sleep now')
      await page.getByText(why).waitFor()
    })
    await press(alpha, 'Sleep now')
    assert.deepEqual(await sent(page, 'sleep_project'), { op: 'sleep_project', project: 'p-alpha' })
    await becomes(page, 'machine', 'm-alpha', { status: 'asleep' })
    await alpha.getByRole('button', { name: 'Wake', exact: true }).waitFor()
  }))

test("a computer's settings and name are saved, and it is removed only after a yes", () =>
  onSettings('machines', async (page) => {
    const laptop = await opened(page, 'my-laptop')
    const logins = laptop.getByRole('switch', { name: "Use the hub's agent logins" })
    await refusing(page, 'update_machine', async (why) => {
      await logins.click()
      await page.getByText(why).waitFor()
      assert.equal(await logins.getAttribute('aria-checked'), 'false')
    })
    await logins.click()
    assert.deepEqual(await sent(page, 'update_machine'), { op: 'update_machine', machine: 'm-laptop', use_hub_logins: true })
    await becomes(page, 'machine', 'm-laptop', { use_hub_logins: true })
    await laptop.getByRole('switch', { name: "Use the hub's agent logins", checked: true }).waitFor()

    const name = laptop.getByRole('textbox', { name: 'Computer name' })
    await name.fill('studio')
    await refusing(page, 'update_machine', async (why) => {
      await name.press('Enter')
      await laptop.getByText(why).waitFor()
      assert.equal(await name.inputValue(), 'studio')
    })
    await name.focus()
    await name.press('Enter')
    assert.deepEqual(await sent(page, 'update_machine'), { op: 'update_machine', machine: 'm-laptop', name: 'studio' })
    await becomes(page, 'machine', 'm-laptop', { name: 'studio' })
    const studio = page.getByRole('group', { name: 'studio', exact: true })

    await press(studio, 'Remove from Corra')
    assert.ok(await unsent(page, 'remove_machine'))
    await refusing(page, 'remove_machine', async (why) => {
      await press(studio, 'Remove from Corra')
      await page.getByText(why).waitFor()
    })
    await press(studio, 'Remove from Corra')
    assert.deepEqual(await sent(page, 'remove_machine'), { op: 'remove_machine', machine: 'm-laptop' })
    await becomes(page, 'machine', 'm-laptop', { status: 'destroyed' })
    await gone(studio)
  }))

test('pairing a computer shows the command to run until the computer is there', () =>
  onSettings('machines', async (page) => {
    await refusing(page, 'create_pairing_code', async (why) => {
      await press(page, 'Pair a computer')
      await page.getByText(why).waitFor()
    })
    await answers(page, 'create_pairing_code', {
      code: 'PAIR42',
      expires_in: 600,
      hub_url: 'https://hub.test',
      command: 'pair --code PAIR42',
    })
    await press(page, 'Pair a computer')
    assert.deepEqual(await sent(page, 'create_pairing_code'), { op: 'create_pairing_code' })
    await page.getByText('pair --code PAIR42').waitFor()
    await becomes(page, 'machine', 'm-laptop', { id: 'm-desk', name: 'desk' })
    await gone(page.getByText('pair --code PAIR42'))
  }))

const rented = (s: Partial<Server>): Server => ({ id: 'srv', name: 'Hetzner server', connected: true, joined: true, created_at: 1, ...s })

test('a server of your own joins with one line', () =>
  onSettings('machines', async (page) => {
    await refusing(page, 'add_server', async (why) => {
      await press(page, 'Add a server')
      await page.getByText(why).waitFor()
      await press(page, 'Cancel')
    })
    await answers(page, 'add_server', { line: 'join --token t0k3n', expires_in: 1800 })
    await press(page, 'Add a server')
    assert.deepEqual(await sent(page, 'add_server'), { op: 'add_server' })
    await page.getByText('join --token t0k3n').waitFor()
    await gone(page.getByRole('alert'))
  }))

test('a server is rented with the plan picked, renamed and deleted, and a refusal keeps the choice', () =>
  onSettings('machines', async (page) => {
    const plan = { memory_gb: 8, disk_gb: 160, hourly: 0.02, currency: 'EUR', shared: true, regions: ['fsn1', 'nbg1'] }
    await answers(page, 'server_offers', {
      regions: [
        { id: 'fsn1', name: 'Falkenstein' },
        { id: 'nbg1', name: 'Nuremberg' },
      ],
      plans: [
        { ...plan, id: 'cx32', name: 'CX32', cpus: 4, monthly: 7 },
        { ...plan, id: 'cx42', name: 'CX42', cpus: 8, monthly: 16 },
      ],
    })
    await press(page, 'Add a server')
    await page.getByRole('radio', { name: 'Hetzner' }).click()
    const key = page.getByLabel('Hetzner key')
    await key.fill('hz-key')
    await refusing(page, 'set_secret', async (why) => {
      await press(page, 'Continue')
      await page.getByText(why).waitFor()
      assert.equal(await key.inputValue(), 'hz-key')
    })
    await refusing(page, 'server_offers', async (why) => {
      await press(page, 'Continue')
      await page.getByText(why).waitFor()
    })
    assert.deepEqual(await sent(page, 'set_secret'), { op: 'set_secret', name: 'hetzner.token', value: 'hz-key' })
    await press(page, 'Try again')
    assert.deepEqual(await sent(page, 'server_offers'), { op: 'server_offers', from: 'hetzner' })

    await page.getByLabel('Location').selectOption('Nuremberg')
    const big = page.getByRole('radio', { name: /CX42/ })
    await big.check()
    const rent = page.getByRole('button', { name: /^Rent for/ })
    await refusing(page, 'rent_server', async (why) => {
      await rent.click()
      await page.getByText(why).waitFor()
      assert.ok(await big.isChecked())
    })
    await rent.click()
    assert.deepEqual(await sent(page, 'rent_server'), {
      op: 'rent_server',
      from: 'hetzner',
      region: 'nbg1',
      plan: 'cx42',
      name: 'Hetzner server',
    })
    await gone(rent)

    await says(page, { t: 'servers', servers: [rented({})] })
    const mine = await opened(page, 'Hetzner server')
    const name = mine.getByRole('textbox', { name: 'Server name' })
    await name.fill('Builds')
    await refusing(page, 'rename_server', async (why) => {
      await name.press('Enter')
      await mine.getByText(why).waitFor()
      assert.equal(await name.inputValue(), 'Builds')
    })
    await name.focus()
    await name.press('Enter')
    assert.deepEqual(await sent(page, 'rename_server'), { op: 'rename_server', server: 'srv', name: 'Builds' })
    await says(page, { t: 'servers', servers: [rented({ name: 'Builds' })] })

    const builds = page.getByRole('group', { name: 'Builds', exact: true })
    await press(builds, 'Remove')
    assert.ok(await unsent(page, 'remove_server'))
    await refusing(page, 'remove_server', async (why) => {
      await press(builds, 'Remove server')
      await builds.getByText(why).waitFor()
    })
    await press(builds, 'Remove server')
    assert.deepEqual(await sent(page, 'remove_server'), { op: 'remove_server', server: 'srv', forget: false })
    await says(page, { t: 'servers', servers: [] })
    await gone(builds)
  }))

const agentOn = (version: string, update?: AgentUpdate): Pick<Machine, 'info'> => ({
  info: {
    hostname: 'beta',
    os: 'Linux',
    cpus: 4,
    memory_mb: 8192,
    runner_version: '0.1.0',
    home: '/root',
    disk_used_mb: 2048,
    agents: [{ kind: 'claude', version, latest: '2.1.0', update }],
  },
})

test('Check now asks for new versions, and an agent behind updates from its own button', () =>
  onSettings('hub', async (page) => {
    await refusing(page, 'check_agents', async (why) => {
      await press(page, 'Check now')
      await page.getByText(why, { exact: false }).waitFor()
    })
    await press(page, 'Check now')
    assert.deepEqual(await sent(page, 'check_agents'), { op: 'check_agents' })
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'hub_version' && c.check))
    await becomes(page, 'machine', 'm-beta', agentOn('2.0.0', { state: 'outdated', latest: '2.1.0' }))
    const claude = await opened(page, 'Claude Code 2.1.0')
    await refusing(page, 'update_agent', async (why) => {
      await press(claude, 'Update')
      await page.getByText(why).waitFor()
    })
    await press(claude, 'Update')
    assert.deepEqual(await sent(page, 'update_agent'), { op: 'update_agent', machine: 'm-beta', agent: 'claude' })
    await becomes(page, 'machine', 'm-beta', agentOn('2.1.0'))
    await gone(claude.getByRole('button', { name: 'Update' }))
  }))

test('a big database shows its size with the hub', () =>
  onSettings('hub', async (page) => {
    await answers(page, 'db_stats', { db_bytes: 3 * 1024 ** 3 })
    await page.getByRole('button', { name: /^Hub / }).click()
    assert.deepEqual(await sent(page, 'db_stats'), { op: 'db_stats' })
    await page
      .getByRole('group', { name: /^Hub / })
      .getByText(/^3(\.\d)? GB$/)
      .waitFor()
  }))

test('another device is signed out after a yes and leaves the list', () =>
  onSettings('hub', async (page) => {
    assert.deepEqual(await sent(page, 'sessions'), { op: 'sessions' })
    const tablet = await opened(page, 'Old tablet')
    await press(tablet, 'Sign out')
    assert.ok(await unsent(page, 'revoke_session'))
    await refusing(page, 'revoke_session', async (why) => {
      await press(tablet, 'Sign out')
      await page.getByText(why).waitFor()
    })
    await press(tablet, 'Sign out')
    assert.deepEqual(await sent(page, 'revoke_session'), { op: 'revoke_session', session: 'tablet' })
    await gone(tablet)
    await page.getByRole('button', { name: 'This browser' }).waitFor()
  }))

test('notifications turn on for this browser, stay on over a reconnect, send a test and turn off again', () =>
  onSettings('general', async (page) => {
    const toggle = (checked: boolean) => page.getByRole('switch', { name: 'Notifications in this browser', checked })
    const subscription = { op: 'push_subscribe', endpoint: 'https://push.test/1', p256dh: 'p256dh', auth: 'auth' }
    await toggle(false).click()
    assert.deepEqual(await sent(page, 'push_key'), { op: 'push_key' })
    assert.deepEqual(await sent(page, 'push_subscribe'), subscription)
    const test = page.getByRole('button', { name: 'Send a test' })
    await test.waitFor()
    await toggle(true).waitFor()
    const browserLine = page.getByText('This browser', { exact: true }).locator('..')
    assert.equal(await browserLine.innerText(), 'This browser', 'the hub knows this browser, yet a caveat shows')
    for (const up of [false, true]) await page.evaluate((v) => window.settingsFixture.setConn(v), up)
    assert.deepEqual(await sent(page, 'push_subscribe'), subscription)

    await refusing(page, 'push_test', async (why) => {
      await test.click()
      await page.getByText(why).waitFor()
    })
    await test.click()
    assert.deepEqual(await sent(page, 'push_test'), { op: 'push_test' })
    await page.getByRole('status').waitFor()

    await toggle(true).click()
    assert.deepEqual(await sent(page, 'push_unsubscribe'), { op: 'push_unsubscribe' })
    await gone(test)
    await toggle(false).waitFor()
  }))

test('the hub hears when you look at Corra and when you look away', () =>
  onSettings('general', async (page) => {
    assert.deepEqual(await sent(page, 'presence'), { op: 'presence', focused: true })
    const devtools = await page.context().newCDPSession(page)
    await devtools.send('Emulation.setFocusEmulationEnabled', { enabled: false })
    const { windowId } = await devtools.send('Browser.getWindowForTarget')
    for (const [windowState, focused] of [
      ['minimized', false],
      ['normal', true],
    ] as const) {
      await devtools.send('Browser.setWindowBounds', { windowId, bounds: { windowState } })
      assert.deepEqual(await sent(page, 'presence'), { op: 'presence', focused })
    }
  }))
