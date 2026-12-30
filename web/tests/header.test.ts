import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { SetupLog } from '../src/proto/SetupLog.ts'
import { answers, becomes, known, refusing, says, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const fakeTransport = path.join(web, 'tests', 'header', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'header'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'fake-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? fakeTransport : null),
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

async function menuLabels(page: Page): Promise<string[]> {
  const menu = page.getByRole('menu')
  await menu.waitFor()
  return menu.getByRole('menuitem').evaluateAll((els) => els.map((e) => e.textContent?.replace(/\s+/g, ' ').trim() ?? ''))
}

async function withPage(viewport: { width: number; height: number }, route: string, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext({ viewport })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/header/index.html${route}`)
    await page.getByRole('heading', { level: 1 }).waitFor()
    await run(page)
  } finally {
    await context.close()
  }
}

test('as the chat narrows the message box keeps every control whole and apart', async () => {
  const controls = [
    '[aria-label="Permissions"]',
    '[aria-label*="tokens of context"]',
    '[aria-label="Model and effort"]',
    '[aria-label="Send"]',
  ]
  await withPage({ width: 1300, height: 700 }, '?popout=1#/t/c', async (page) => {
    const box = page.locator('[data-ui="composer"]')
    for (const selector of controls) await box.locator(selector).waitFor()
    for (const width of [1300, 900, 660, 500, 420, 340]) {
      await page.setViewportSize({ width, height: 700 })
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))))
      const wrong = await box.evaluate((el, controls) => {
        const own = el.getBoundingClientRect()
        const field = el.querySelector('[data-composer]')!.getBoundingClientRect()
        const at = controls.map((c) => el.querySelector(c)!.getBoundingClientRect())
        return controls.filter((_, i) => {
          const r = at[i]!
          const next = at[i + 1]
          const inLine = field.top < r.bottom && field.bottom > r.top
          const onField = inLine && r.left < field.right - 0.5 && r.right > field.left + 0.5
          return r.width < 16 || r.left < own.left || r.right > own.right + 0.5 || (next && r.right > next.left + 0.5) || onField
        })
      }, controls)
      assert.deepEqual(wrong, [], `at ${width} px`)
    }
  })
})

test('fork shows in the thread menu and on the timeline for the same threads', async () => {
  for (const [id, forks] of [
    ['a', true],
    ['b', false],
  ] as const)
    await withPage({ width: 1280, height: 800 }, `#/t/${id}`, async (page) => {
      await page.getByText('Reply a').waitFor()
      const onTimeline = await page.locator('main').getByRole('button', { name: 'Fork' }).count()
      await page.locator(`a[href="#/t/${id}"]`).click({ button: 'right' })
      const inMenu = (await menuLabels(page)).some((l) => l.startsWith('Fork'))
      assert.deepEqual([inMenu, onTimeline > 0], [forks, forks], id)
    })
})

test('Ctrl+Z brings a trashed thread back, but not while there is a draft to undo', () =>
  withPage({ width: 1326, height: 644 }, '#/t/a', async (page) => {
    const rows = page.locator('aside a[href="#/t/b"]')
    await rows.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Move to trash' }).click()
    await rows.waitFor({ state: 'detached' })
    const draft = page.locator('[data-composer]')
    await draft.click()
    await page.keyboard.type('half a thought')
    await page.keyboard.press('Control+z')
    assert.notEqual(await draft.inputValue(), 'half a thought')
    assert.equal(await rows.count(), 0)
    await draft.fill('')
    await page.keyboard.press('Control+z')
    await rows.waitFor()
    assert.equal(await page.getByRole('button', { name: /^Undo/ }).count(), 0)
  }))

const wide = { width: 1280, height: 800 }

test('Rewind asks first, and gives the message back to the box once the hub did it', () =>
  withPage(wide, '#/t/a', async (page) => {
    const chat = page.locator('main')
    const rewind = chat.getByRole('button', { name: 'Rewind', exact: true })
    const draft = page.locator('[data-composer]')
    await rewind.click()
    assert.ok(await unsent(page, 'rewind_thread'))
    await refusing(page, 'rewind_thread', async (why) => {
      await rewind.click()
      await page.getByText(why).waitFor()
      assert.equal(await draft.inputValue(), '')
    })
    await rewind.click()
    assert.deepEqual(await sent(page, 'rewind_thread'), { op: 'rewind_thread', thread: 'a', turn: 't1' })
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('[data-composer]')!.value === 'Ask a')
    await chat.getByRole('button', { name: 'Cancel', exact: true }).waitFor({ state: 'detached' })
  }))

test('a thread forks from a message or whole, and opens the fork', () =>
  withPage(wide, '#/t/a', async (page) => {
    const fork = page.locator('main').getByRole('button', { name: 'Fork' })
    await refusing(page, 'fork_thread', async (why) => {
      await fork.click()
      await page.getByText(why).waitFor()
    })
    const made = await known(page, 'thread', 'a')
    await answers(page, 'fork_thread', { ...made, id: 'f1' })
    await fork.click()
    assert.deepEqual(await sent(page, 'fork_thread'), { op: 'fork_thread', thread: 'a', turn: 't1' })
    await page.waitForFunction(() => location.hash === '#/t/f1')

    await answers(page, 'fork_thread', { ...made, id: 'f2' })
    await page.locator('aside a[href="#/t/a"]').click({ button: 'right' })
    await page.getByRole('menuitem', { name: /^Fork/ }).click()
    assert.deepEqual(await sent(page, 'fork_thread'), { op: 'fork_thread', thread: 'a' })
    await page.waitForFunction(() => location.hash === '#/t/f2')
  }))

test('a thread moves to another project, with the others from its repo when asked', () =>
  withPage(wide, '#/t/a', async (page) => {
    await answers(page, 'threads_alike', { repo: 'shop', others: 2 })
    await page.locator('aside a[href="#/t/b"]').click({ button: 'right' })
    await page.getByRole('menuitem', { name: /^Move to project/ }).click()
    const dialog = page.getByRole('dialog', { name: 'Move to a project' })
    assert.deepEqual(await sent(page, 'threads_alike'), { op: 'threads_alike', thread: 'b' })
    await dialog.getByRole('checkbox').check()
    const library = dialog.getByRole('button', { name: /^library/ })
    await refusing(page, 'move_thread', async (why) => {
      await library.click()
      await dialog.getByText(why).waitFor()
      assert.ok(await dialog.getByRole('checkbox').isChecked())
    })
    await answers(page, 'move_thread', { moved: 3, stayed: 0 })
    await library.click()
    assert.deepEqual(await sent(page, 'move_thread'), { op: 'move_thread', thread: 'b', project: 'q', alike: true })
    await dialog.waitFor({ state: 'detached' })
  }))

test('an answer in the open thread is marked seen, one elsewhere is not, and a seen one can be unread again', () =>
  withPage(wide, '#/t/a', async (page) => {
    await becomes(page, 'thread', 'b', { last_reply_seq: 7 })
    await becomes(page, 'thread', 'a', { last_reply_seq: 9 })
    assert.deepEqual(await sent(page, 'mark_seen'), { op: 'mark_seen', thread: 'a', seq: 9 })
    assert.ok(await unsent(page, 'mark_seen'), 'an answer nobody looked at was marked seen')
    const menu = async () => {
      await page.locator('aside a[href="#/t/b"]').click({ button: 'right' })
      return page.getByRole('menuitem', { name: 'Mark as unread' })
    }
    assert.equal(await (await menu()).isDisabled(), true)
    await page.keyboard.press('Escape')
    await becomes(page, 'thread', 'b', { seen_seq: 7 })
    await (await menu()).click()
    assert.deepEqual(await sent(page, 'mark_unread'), { op: 'mark_unread', thread: 'b' })
  }))

test('a failed setup shows over its thread until it is dismissed, and a held script runs from there', () =>
  withPage(wide, '#/t/c', async (page) => {
    const failure: SetupLog = { machine: 'awake', ok: false, at: 1, log: 'make: *** no rule', dismissed: false }
    await says(page, { t: 'project_status', project: 'p', setups: [failure] })
    const notice = page
      .locator('main')
      .getByRole('status')
      .filter({ has: page.getByRole('button', { name: 'Dismiss' }) })
    await notice.getByRole('button', { name: 'Show log' }).click()
    await notice.getByText('make: *** no rule').waitFor()
    await refusing(page, 'dismiss_setup_failure', async (why) => {
      await notice.getByRole('button', { name: 'Dismiss' }).click()
      await page.getByText(why).waitFor()
    })
    await becomes(page, 'project', 'p', { script: 'make all', script_by: 'agent' })
    await notice.getByRole('button', { name: 'Run it' }).click()
    assert.deepEqual(await sent(page, 'rerun_setup'), { op: 'rerun_setup', project: 'p', machine: 'awake' })
    await notice.getByRole('button', { name: 'Dismiss' }).click()
    assert.deepEqual(await sent(page, 'dismiss_setup_failure'), { op: 'dismiss_setup_failure', project: 'p', machine: 'awake' })
    await says(page, { t: 'project_status', project: 'p', setups: [{ ...failure, dismissed: true }] })
    await notice.waitFor({ state: 'detached' })
  }))

test('a command left running stops from under the thread', () =>
  withPage(wide, '#/t/a', async (page) => {
    const work = (items: Record<string, string>[]) => says(page, { t: 'status', thread: 'a', status: { agents: [], work: items } })
    await work([{ id: 'job-1', kind: 'command', label: 'make watch' }])
    const stop = page.locator('main').getByRole('button', { name: 'Stop', exact: true })
    await refusing(page, 'stop_agent', async (why) => {
      await stop.click()
      await page.getByText(why).waitFor()
    })
    await stop.click()
    assert.deepEqual(await sent(page, 'stop_agent'), { op: 'stop_agent', thread: 'a', tool: 'job-1' })
    await work([])
    await stop.waitFor({ state: 'detached' })
  }))

test('opening the usage limits asks for fresh ones and shows them', () =>
  withPage(wide, '#/t/a', async (page) => {
    const open = page.getByRole('button', { name: /^Usage limits/ })
    await refusing(page, 'refresh_usage', async (why) => {
      await open.click()
      await page.getByText(why).waitFor()
      await page.keyboard.press('Escape')
    })
    const window = { key: 'week', label: 'This week', used_pct: 42, resets_at: Date.now() + 86_400_000, blocked: false }
    await answers(page, 'refresh_usage', [
      { agent: 'claude', updated_at: Date.now(), windows: [window], refreshable: true, complete: true },
    ])
    await open.click()
    assert.deepEqual(await sent(page, 'refresh_usage'), { op: 'refresh_usage' })
    await page.getByRole('dialog', { name: 'Usage limits' }).getByText('42%', { exact: true }).waitFor()
  }))

test('the output of an old step loads when it is opened, and again after it failed', () =>
  withPage(wide, '#/t/d', async (page) => {
    const step = page.locator('main [data-ui="tool-call"]')
    await refusing(page, 'event_detail', async (why) => {
      await step.getByRole('button').first().click()
      await step.getByText(why).waitFor()
    })
    await answers(page, 'event_detail', {
      seq: 2,
      ts: 1_700_000_002_000,
      kind: 'item_completed',
      turn: 't1',
      item: {
        id: 'd-build',
        type: 'tool_call',
        name: 'Bash',
        input: { command: 'make all' },
        output: { text: 'linked 14 objects', is_error: false },
        status: 'completed',
      },
    })
    await step.getByRole('button', { name: 'Retry' }).click()
    assert.deepEqual(await sent(page, 'event_detail'), { op: 'event_detail', thread: 'd', seq: 2 })
    await step.getByText('linked 14 objects').waitFor()
  }))

test('once its machine is back, a thread shows its changes, its pull request and what it cost', () =>
  withPage(wide, '?popout=1#/t/c', async (page) => {
    const file = { path: 'map.ts', added: 12, removed: 3, binary: false, untracked: false }
    await answers(page, 'changes', [{ repo: '.', base: 'main', branch: 'warn-early', files: [file] }])
    await answers(page, 'thread_pr', {
      repo: 'acme/rivers',
      number: 31,
      title: 'Warn early',
      url: 'https://code.test/31',
      draft: false,
      state: 'open',
      head: 'warn-early',
      base: 'main',
      checks: null,
    })
    const totals = {
      input_tokens: 100,
      output_tokens: 20,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      reported_usd: 1.25,
      estimated_usd: 0,
      calls_usd: 0,
      unpriced_tokens: 0,
      turns: 1,
      timed_turns: 1,
      duration_ms: 1000,
      compactions: 0,
    }
    await answers(page, 'usage_stats', {
      range: 'all',
      filter: {},
      until: 0,
      step: 'day',
      buckets: [],
      totals,
      agents: [{ key: 'claude', totals }],
      models: [],
      projects: [],
      threads: [],
      more_threads: 0,
    })
    await sent(page, 'changes')
    for (const status of ['offline', 'connected'] as const) await becomes(page, 'machine', 'awake', { status })
    assert.deepEqual(await sent(page, 'changes'), { op: 'changes', thread: 'c' })
    assert.deepEqual(await sent(page, 'thread_pr'), { op: 'thread_pr', thread: 'c', branch: 'warn-early' })
    await page.locator('main h1 button:visible').click()
    const card = page.getByRole('dialog', { name: 'Thread details' })
    assert.equal(await card.getByRole('link', { name: /#31/ }).getAttribute('href'), 'https://code.test/31')
    await card.getByText('+12').waitFor()
    const { range, thread } = await sent(page, 'usage_stats')
    assert.deepEqual([range, thread], ['all', 'c'])
    await card.getByRole('button', { name: /\$1\.25/ }).waitFor()
  }))
