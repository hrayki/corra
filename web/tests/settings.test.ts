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
    await page.getByRole('heading', { name: 'Updates' }).waitFor({ timeout: 5000 })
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
    assert.equal(await page.getByRole('switch', { name: 'Android phone', exact: true }).count(), 0)
    await page.goto(`${base}tests/settings/index.html#/settings/machines`)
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

test('the phone waits for the key it runs on and never shows as another machine', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html?phone-key-missing#/settings/machines`)
    const toggle = page.getByRole('switch', { name: 'Android phone', exact: true })
    await toggle.waitFor({ timeout: 5000 })
    assert.equal(await toggle.isDisabled(), true)
    await page.getByText('It runs on Agent37: add its key in Keys first.').waitFor({ timeout: 1000 })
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

test('rules changed somewhere else show here, and never replace unsaved text', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByLabel('Shared rules')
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

test('idle machines sleep after the minutes set on the Machines page', async () => {
  const { context, page } = await machinesPage()
  try {
    const field = page.getByLabel('Sleep idle machines after minutes', { exact: true })
    await field.waitFor({ timeout: 2000 })
    assert.equal(await field.inputValue(), '15')
    await field.fill('30')
    await field.blur()
    await page.waitForFunction(() =>
      window.settingsCalls.some((c) => c.op === 'set_settings' && (c.settings as { idle_minutes?: number }).idle_minutes === 30),
    )
    await page.waitForFunction(
      () => document.querySelector<HTMLInputElement>('[aria-label="Sleep idle machines after minutes"]')?.value === '30',
    )
    assert.equal(await field.inputValue(), '30')
    await page.getByText('Cloud machines sleep after 30 idle minutes and keep their disk.').waitFor({ timeout: 2000 })
    await field.fill('0')
    await field.blur()
    await page.getByText('A whole number of minutes from 1 to 1440 (24 hours).').waitFor({ timeout: 2000 })
    await field.fill('1441')
    await field.press('Enter')
    await page.getByText('A whole number of minutes from 1 to 1440 (24 hours).').waitFor({ timeout: 2000 })
    assert.equal(
      await page.evaluate(() =>
        window.settingsCalls.some((c) => {
          const minutes = (c.settings as { idle_minutes?: number } | undefined)?.idle_minutes
          return c.op === 'set_settings' && (minutes === 0 || minutes === 1441)
        }),
      ),
      false,
    )
  } finally {
    await context.close()
  }
})

test('temporary machine limits are editable and show use per project and in total', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/machines`)
    const section = page.locator('section').filter({ has: page.getByRole('heading', { name: /^Temporary machines/ }) })
    await section.waitFor({ timeout: 5000 })
    const perProject = section.getByRole('textbox', { name: 'Temporary machines per project' })
    const total = section.getByRole('textbox', { name: 'Temporary machines in total' })
    assert.equal(await perProject.inputValue(), '3')
    assert.equal(await total.inputValue(), '6')
    await section.getByText('alpha 1 · beta 0 · laptop 0', { exact: true }).waitFor({ timeout: 2000 })
    await section.getByText('1 in total', { exact: true }).waitFor({ timeout: 2000 })
    await perProject.fill('5')
    await perProject.press('Enter')
    await page.waitForFunction(() =>
      window.settingsCalls.some(
        (c) =>
          c.op === 'set_settings' &&
          (c.settings as { max_temporary_machines_per_project?: number }).max_temporary_machines_per_project === 5,
      ),
    )
    assert.equal(await perProject.inputValue(), '5')
    await total.fill('9')
    await total.press('Enter')
    await page.waitForFunction(() =>
      window.settingsCalls.some(
        (c) => c.op === 'set_settings' && (c.settings as { max_temporary_machines_total?: number }).max_temporary_machines_total === 9,
      ),
    )
    assert.equal(await total.inputValue(), '9')
    await perProject.fill('0')
    await perProject.press('Enter')
    await section.getByText('Temporary machines per project must be between 1 and 100.').waitFor({ timeout: 2000 })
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

test('thread behaviour lives on Agents, the phone on Machines, and General keeps appearance and notifications', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/general`)
    await page.getByRole('heading', { name: 'Appearance' }).waitFor({ timeout: 5000 })
    await page.getByRole('heading', { name: 'Notifications' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByText('Auto-compact', { exact: true }).count(), 0)
    assert.equal(await page.getByRole('heading', { name: 'Threads' }).count(), 0)
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    await page.getByRole('heading', { name: 'Threads' }).waitFor({ timeout: 5000 })
    const threads = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Threads' }) })
    await threads.getByText('Auto-compact', { exact: true }).waitFor({ timeout: 5000 })
    await threads.getByText('Compact idle threads', { exact: true }).waitFor({ timeout: 5000 })
    await threads.getByText('Auto-resume after usage limit', { exact: true }).waitFor({ timeout: 5000 })
    await threads.getByText('Auto-settle idle threads', { exact: true }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByRole('heading', { name: 'Android phone' }).count(), 0)
    await page.goto(`${base}tests/settings/index.html#/settings/machines`)
    await page.getByRole('heading', { name: 'Android phone' }).waitFor({ timeout: 5000 })
    assert.equal(await page.getByText('Auto-compact', { exact: true }).count(), 0)
  } finally {
    await context.close()
  }
})

test('the compaction settings say what each agent does with them', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const threads = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Threads' }) })
    const says = (agent: string, text: string) =>
      threads
        .locator('dt', { hasText: agent })
        .locator('xpath=following-sibling::dd[1]')
        .and(threads.getByText(text, { exact: true }))
        .waitFor({ timeout: 5000 })
    const full = 'when its context is nearly full'
    const idle = ', and when idle over 200,000 tokens'
    await says('Claude Code', full + idle)
    await says('Antigravity', full)

    await threads.getByRole('button', { name: 'Custom' }).click()
    await threads.getByRole('button', { name: '1M', exact: true }).click()
    await says('Claude Code', `at 1,000,000 tokens${idle}`)
    await says('Codex', `at 784,800 tokens, its highest${idle}`)
    await says('OpenCode', `${full}, as it takes no custom size`)

    await threads.getByRole('button', { name: 'Off' }).click()
    await says('OpenCode', 'never when long')
    await says('Codex', `${full}, as it can't turn that off${idle}`)
  } finally {
    await context.close()
  }
})

test('saving shared rules and the git identity shows Saved beside the control', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/agents`)
    const rules = page.getByLabel('Shared rules')
    await rules.waitFor({ timeout: 5000 })
    await rules.fill('saved rules')
    await rules.locator('..').getByRole('button', { name: 'Save' }).click()
    await page.getByRole('status').filter({ hasText: 'Saved' }).waitFor({ timeout: 3000 })
    const git = page.locator('section').filter({ has: page.getByRole('heading', { name: /^Git identity/ }) })
    await git.getByLabel('Name').fill('Ada')
    await git.getByRole('button', { name: 'Save', exact: true }).click()
    await git.getByRole('status').filter({ hasText: 'Saved' }).waitFor({ timeout: 3000 })
    await page.waitForFunction(() =>
      window.settingsCalls.some(
        (c) => c.op === 'set_settings' && (c.settings as { git_identity?: { name: string } }).git_identity?.name === 'Ada',
      ),
    )
  } finally {
    await context.close()
  }
})

test('saving a key shows Saved beside its row', async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 2400 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/settings/index.html#/settings/keys`)
    const services = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Services' }) })
    await services.waitFor({ timeout: 5000 })
    await services.getByRole('button', { name: 'Add', exact: true }).first().click()
    await page.getByLabel('Exa').fill('exa-test-key')
    await page.getByLabel('Exa').locator('..').getByRole('button', { name: 'Save', exact: true }).click()
    await services.getByRole('status').filter({ hasText: 'Saved' }).waitFor({ timeout: 3000 })
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'set_secret' && c.name === 'exa.api_key'))
  } finally {
    await context.close()
  }
})

test('one check covers the hub and the app, and each offers its own update', async () => {
  await withDesktopPage(async (page) => {
    await page.goto(`${base}tests/settings/index.html#/settings/hub`)
    const updates = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Updates' }) })
    await updates.getByText('Not checked yet').waitFor({ timeout: 5000 })
    await updates.getByRole('button', { name: 'Check now' }).click()
    await updates.getByText('The hub and the app are up to date').waitFor({ timeout: 3000 })
    await updates.getByText('Checked just now').waitFor({ timeout: 3000 })

    await page.goto(`${base}tests/settings/index.html?updates=1#/settings/hub`)
    await updates.getByRole('button', { name: 'Check now' }).click()
    await updates.getByText('The hub and the app have updates').waitFor({ timeout: 5000 })
    await updates.getByRole('button', { name: 'Update app' }).click()
    await page.waitForFunction(() => window.appInstalls === 1)
    await updates.getByRole('button', { name: 'Update hub' }).click()
    await updates.getByRole('button', { name: 'Update now' }).click()
    await page.waitForFunction(() => window.settingsCalls.some((c) => c.op === 'switch_hub' && c.version === 'v0.18.0'))
  })
})

test('every settings page fits a 320px wide screen without sideways scrolling', async () => {
  const context = await browser.newContext({ viewport: { width: 320, height: 900 } })
  const page = await context.newPage()
  try {
    const pages: [string, string][] = [
      ['general', 'Appearance'],
      ['agents', 'Agents'],
      ['keys', 'Keys'],
      ['machines', 'Machines'],
      ['hub', 'Hub'],
    ]
    for (const [pageKey, heading] of pages) {
      await page.goto(`${base}tests/settings/index.html#/settings/${pageKey}`)
      await page.getByRole('heading', { name: heading, exact: true }).waitFor({ timeout: 5000 })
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
