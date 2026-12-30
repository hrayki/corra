import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { HubToApp } from '../src/proto/HubToApp.ts'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'
import type { JsonValue } from '../src/proto/serde_json/JsonValue.ts'
import type { Moves } from './long-thread/fixture.tsx'

const web = path.resolve(import.meta.dirname, '..')
const TURNS = 200
const NEEDLE_TURN = 9
let server: ViteDevServer
let browser: Browser

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'long-thread'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
  })
  await server.listen()
  browser = await chromium.launch({ args: ['--disable-smooth-scrolling'] })
})

after(async () => {
  await browser?.close()
  await server?.close()
})

const starts: number[] = []
const history: StoredEvent[] = []
const add = (e: { kind: StoredEvent['kind'] } & Record<string, unknown>) =>
  history.push({ seq: history.length + 1, ts: 1_700_000_000_000 + history.length * 1000, ...e } as StoredEvent)

for (let n = 1; n <= TURNS; n++) {
  const turn = `turn-${n}`
  starts.push(history.length + 1)
  add({ kind: 'turn_started', turn, settings: {}, input: [{ type: 'text', text: `Question ${n}` }] })
  for (let i = 0; i < n % 4; i++)
    add({
      kind: 'item_completed',
      turn,
      item: { id: `${turn}-s${i}`, type: 'tool_call', name: 'Bash', input: { command: `step ${i}` }, status: 'completed' },
    })
  const long = `${'Some words of the answer. '.repeat(4 + ((n * 37) % 90))}\n\n${n % 3 ? '' : '```ts\n' + 'const a = 1\n'.repeat(n % 17) + '```'}`
  add({
    kind: 'item_completed',
    turn,
    item: { id: `${turn}-a`, type: 'agent_message', text: `Answer ${n}${n === NEEDLE_TURN ? ' has the needle' : ''}\n\n${long}` },
  })
  add({ kind: 'turn_completed', turn, outcome: 'completed' })
}
const needle = history.find((e) => e.kind === 'item_completed' && e.item.type === 'agent_message' && e.item.text.includes('needle'))!.seq

const pageBefore = (before: number, turns: number) => {
  const older = starts.filter((s) => s < before)
  const from = older.at(-turns) ?? 1
  return { events: history.filter((e) => e.seq >= from && e.seq < before), from_seq: from, earlier: from > 1 }
}

type Asked = { id: number; op: string; before_seq?: number; to_seq?: number; query?: string }

function answer(call: Asked, say: (m: HubToApp) => void) {
  if (call.op === 'subscribe') {
    say({ t: 'window', thread: 'long', ...pageBefore(Infinity, 4) })
    return { last_seq: history.length }
  }
  if (call.op === 'earlier') {
    const down =
      call.to_seq === undefined ? 0 : starts.filter((s) => s < call.before_seq!).length - starts.filter((s) => s <= call.to_seq!).length + 1
    return pageBefore(call.before_seq!, Math.max(6, down))
  }
  if (call.op === 'find') return { hits: [{ seq: needle, n: 1 }], capped: false }
  return null
}

const SIZES = { phone: { width: 390, height: 844 }, desktop: { width: 1326, height: 644 } }

const framesLater = (page: Page, frames: number) =>
  page
    .evaluate(
      (n) =>
        new Promise<void>((done) => {
          const next = (left: number) => (left ? requestAnimationFrame(() => next(left - 1)) : done())
          next(n)
        }),
      frames,
    )
    .catch(() => console.debug('the page closed before its answer'))

async function reading(size: keyof typeof SIZES, run: (page: Page, asked: Asked[]) => Promise<void>) {
  const asked: Asked[] = []
  const context = await browser.newContext({ viewport: SIZES[size] })
  const page = await context.newPage()
  await page.routeWebSocket(/\/app\?/, (ws) => {
    const say = (m: HubToApp) => ws.send(JSON.stringify(m))
    ws.onMessage((text) => {
      const call: Asked = JSON.parse(String(text))
      asked.push(call)
      const ok = answer(call, say) as JsonValue
      void (call.op === 'earlier' ? framesLater(page, 8) : Promise.resolve()).then(() => say({ t: 'reply', id: call.id, ok }))
    })
    say({
      t: 'snapshot',
      projects: [],
      deleted_projects: [],
      machines: [],
      threads: [
        {
          id: 'long',
          project: 'p1',
          title: 'Long thread',
          agent: 'claude',
          cwd: '~',
          settings: {},
          status: 'idle',
          last_seq: history.length,
          last_reply_seq: 0,
          seen_seq: 0,
          created_at: 1,
          updated_at: 1,
          nested: false,
        },
      ],
      providers: [],
      picks: [],
      harnesses: [],
      logins: [],
      accounts: [],
      servers: [],
      choices: [],
    })
  })
  try {
    await page.goto(`${server.resolvedUrls!.local[0]}tests/long-thread/index.html`)
    if (size === 'phone') await page.addStyleTag({ content: '.overflow-y-auto { overflow-anchor: none !important }' })
    await page.getByText(`Answer ${TURNS}`, { exact: true }).waitFor()
    await page.mouse.move(SIZES[size].width / 2, SIZES[size].height / 2)
    await run(page, asked)
  } finally {
    await context.close()
  }
}

const settled = (page: Page) =>
  page.evaluate(
    () =>
      new Promise<void>((done) => {
        let still = 0
        let last = ''
        const look = () => {
          const now = `${document.querySelectorAll('[data-turn]').length} ${document.querySelectorAll('[data-resting]').length}`
          still = now === last ? still + 1 : 0
          last = now
          if (still > 30) done()
          else requestAnimationFrame(look)
        }
        look()
      }),
  )

const WHEEL = 500

async function wheel(page: Page, times: number, by: number) {
  const stop = await page.evaluateHandle(() => window.watchLines())
  for (let i = 0; i < times; i++) await page.mouse.wheel(0, by)
  await settled(page)
  return stop.evaluate((f) => f())
}

function onlyTheWheel({ steps }: Moves, times: number, by: number) {
  const byWheel = Array.from({ length: times }, (_, i) => -by * (i + 1))
  const odd = steps.filter((s) => ![...byWheel, s.room].some((n) => Math.abs(s.by - n) <= 2))
  assert.deepEqual(odd, [], `the lines moved by ${steps.map((s) => s.by).join(', ')}`)
  const all = Math.abs(steps.reduce((a, s) => a + s.by, 0))
  assert.ok(all <= times * Math.abs(by) + 2, `${all} px for ${times} turns of the wheel`)
}

for (const size of ['phone', 'desktop'] as const) {
  test(`scrolling up fast through turns that load moves the lines by the wheel alone, on a ${size}`, () =>
    reading(size, async (page, asked) => {
      for (let i = 0; i < 6; i++) onlyTheWheel(await wheel(page, 8, -WHEEL), 8, -WHEEL)
      assert.ok(asked.some((c) => c.op === 'earlier'))
      assert.ok((await page.locator('[data-turn]').count()) > 40)
      assert.ok((await page.locator('[data-resting]').count()) > 0, 'every turn that loaded was drawn')
    }))

  test(`a jump to an old hit lands on it and nothing moves around it after, on a ${size}`, () =>
    reading(size, async (page, asked) => {
      await page.keyboard.press('Control+f')
      await page.getByRole('textbox', { name: 'Find in thread' }).fill('needle')
      const hit = page.getByText('has the needle')
      await hit.waitFor()
      assert.ok(asked.some((c) => c.op === 'find' && c.query === 'needle'))
      await settled(page)
      const top = () => hit.evaluate((el) => el.getBoundingClientRect().top)
      const at = await top()
      assert.ok(at > 0 && at < SIZES[size].height, `the hit is at ${at}`)
      assert.ok((await page.locator('[data-resting]').count()) > 100, 'the jump drew every turn on the way')
      onlyTheWheel(await wheel(page, 5, WHEEL), 5, WHEEL)
      onlyTheWheel(await wheel(page, 5, -WHEEL), 5, -WHEEL)
      assert.ok(Math.abs((await top()) - at) <= 2, `the hit moved from ${at} to ${await top()}`)
    }))
}
